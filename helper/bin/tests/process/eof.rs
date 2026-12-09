use super::*;

/// Closing a terminal does not exit its process. EOF stops input/read interest, while
/// the helper retains the child until its own input closes and cleanup reaps it.
/// Linux only: Darwin keeps a terminal open for its session once any of the session's processes opened /dev/tty, which
/// the shell a Mac's pane starts its program through (`exec -l`) does, and a session leader cannot let go of it
/// (TIOCNOTTY: EINVAL); there the master never reads the end of a program that closed its terminal and goes on.
#[test]
#[cfg_attr(not(target_os="linux"), ignore = "Linux's: Darwin keeps a pane's terminal open for its session (eof.rs)")]
fn terminal_eof_rejects_input_and_helper_eof_reaps_the_child() {
    let mut app=App::new();
    let fifo=app.root.join("terminal-gate");let ready=app.root.join("terminal-closed");
    let path=std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    unsafe extern "C" {fn mkfifo(path:*const std::ffi::c_char,mode:u32)->i32;fn kill(pid:i32,signal:i32)->i32;}
    assert_eq!(unsafe{mkfifo(path.as_ptr(),0o600)},0);
    let mut gate=std::fs::OpenOptions::new().read(true).write(true).open(&fifo).unwrap();
    let quote=|text:&str|format!("'{}'",text.replace('\'',"'\\''"));
    let script="import os,signal,sys; signal.signal(signal.SIGHUP,signal.SIG_IGN); gate=os.open(sys.argv[1],os.O_RDONLY); os.read(gate,1); [os.close(fd) for fd in range(3)]; open(sys.argv[2],'w').close(); os.read(gate,1)";
    app.call(1,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:0,login:Some(true),command:Some(format!("exec /usr/bin/python3 -c {} {} {}",quote(script),quote(fifo.to_str().unwrap()),quote(ready.to_str().unwrap()))),..Default::default()}.encoded());
    let pane=commands::MuxCreate::read_result(&app.result(1)).unwrap().pane;
    app.call(2,commands::MuxProcess::PART,commands::MuxProcess::ID,api::MuxProcessParams{pane}.encoded());
    let process=commands::MuxProcess::read_result(&app.result(2)).unwrap().process.unwrap();
    struct Child(Option<u32>);
    impl Drop for Child {fn drop(&mut self){if let Some(pid)=self.0{unsafe{kill(pid as i32,9);}}}}
    let mut child=Child(Some(process.pid));
    app.call(3,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:1,pane,grid:None,above:None}.encoded());app.result(3);
    gate.write_all(&[1]).unwrap();
    let start=Instant::now();
    for _ in 0.. {if ready.is_file(){break}assert!(start.elapsed()<Duration::from_secs(30),"fixture did not close its terminal");io::wait(&[],Some(10));}
    // This round trip advances Native after the physical slave closed, before the input request.
    app.call(4,commands::MuxProcess::PART,commands::MuxProcess::ID,api::MuxProcessParams{pane}.encoded());
    let current=commands::MuxProcess::read_result(&app.result(4)).unwrap().process.unwrap();
    assert_eq!((current.pid,current.seconds,current.microseconds),(process.pid,process.seconds,process.microseconds));
    app.call(5,commands::PtySend::PART,commands::PtySend::ID,api::PtySendParams{object:1,bytes:b"unwritable".to_vec()}.encoded());
    let Envelope::Result(answer)=app.take(|e|matches!(e,Envelope::Result(r) if r.call==5))else{unreachable!()};
    assert!(matches!(answer.outcome,Outcome::Error(_)),"closed terminal input must fail, got {:?}",answer.outcome);
    assert_eq!(unsafe{kill(process.pid as i32,0)},0,"terminal EOF must not invent process exit");
    app.end();
    child.0=None;
    assert_eq!(unsafe{kill(process.pid as i32,0)},-1,"helper input EOF must finish child reaping");
}

/// A second stdin writer must not keep a stdio helper alive after its actual parent exits.
#[cfg(target_os="linux")]
#[test]
fn parent_exit_ends_helper_with_inherited_stdin_still_open() {
    let mut app=App::new();app.end();
    let helper=std::env::var_os("DISPATCH_TEST_HELPER").unwrap_or_else(||env!("CARGO_BIN_EXE_dispatch-helper").into());
    // The isolated supervisor adopts and reaps the helper. The Rust test process never becomes a subreaper.
    let script=r#"
import ctypes,os,select,signal,subprocess,sys,time
assert ctypes.CDLL(None,use_errno=True).prctl(36,1,0,0,0)==0
root,helper,call=sys.argv[1:]
read,write=os.pipe()
answer,output=os.pipe()
os.write(write,bytes.fromhex(call))
notice,send=os.pipe()
parent=os.fork()
if parent==0:
    os.close(notice)
    env=dict(os.environ,HOME=root,DISPATCH_TEST_ROOT=root,SHELL='/bin/sh',CODEX_HOME=root+'/codex',CLAUDE_CONFIG_DIR=root+'/claude',PI_CODING_AGENT_DIR=root+'/pi',XDG_CONFIG_HOME=root+'/config',XDG_DATA_HOME=root+'/data',TMUX_TMPDIR=root+'/tmux',HERDR_SOCKET_PATH=root+'/herdr.sock')
    for key in ('DISPATCH_CAPTURE','DISPATCH_REPLAY','TMUX','TMUX_PANE'):env.pop(key,None)
    with open(root+'/parent-helper.log','wb') as log:
        child=subprocess.Popen([helper,'local'],stdin=read,stdout=output,stderr=log,env=env,start_new_session=True)
    os.write(send,str(child.pid).encode());os.close(send)
    # The helper answers only once it serves, after Told installed the parent's native exit descriptor
    # (native startup is lazy since 0d22f798, so its directory no longer marks this).
    os._exit(0 if select.select([answer],[],[],15)[0] and child.poll() is None else 2)
# The supervisor keeps the answer pipe's read end: an ended reader cannot be what ends the helper.
os.close(send);os.close(read);os.close(output)
child=None
try:
    assert select.select([notice],[],[],15)[0],'parent did not report its helper'
    child=int(os.read(notice,64));os.close(notice)
    assert os.waitpid(parent,0)[1]==0,'helper did not answer its first call'
    # The supervisor retains write throughout this wait: stdin EOF cannot explain success.
    exitfd=os.pidfd_open(child)
    try:assert select.select([exitfd],[],[],15)[0],'helper survived its parent with inherited stdin open'
    finally:os.close(exitfd)
    assert os.waitpid(child,0)[1]==0,'helper failed instead of completing cleanup'
    child=None
finally:
    os.close(write)
    if child is not None:
        try:os.kill(child,signal.SIGTERM)
        except ProcessLookupError:pass
        end=time.monotonic()+5
        while time.monotonic()<end:
            try:pid,status=os.waitpid(child,os.WNOHANG)
            except ChildProcessError:break
            if pid:break
            time.sleep(.01)
        else:
            os.kill(child,signal.SIGKILL);os.waitpid(child,0)
"#;
    let mut call=Vec::new();
    messages::wire::sized(&mut call,|out|Envelope::Call(EnvelopeCall{route:0,call:1,part:commands::MuxOpen::PART,command:commands::MuxOpen::ID,params:api::MuxOpenParams{ features: None,object:1,key:api::MuxKey::Backends}.encoded()}).write(out));
    let output=Command::new("/usr/bin/python3").args(["-c",script]).arg(&app.root).arg(helper).arg(call.iter().map(|b|format!("{b:02x}")).collect::<String>()).output().unwrap();
    assert!(output.status.success(),"{}; {}",String::from_utf8_lossy(&output.stderr),std::fs::read_to_string(app.root.join("parent-helper.log")).unwrap_or_default());
}

/// A process exit belongs to its child, even while an independent descendant keeps the slave open.
#[cfg(target_os="linux")]
#[test]
fn owned_child_exit_is_reported_while_a_descendant_holds_the_terminal() {
    if std::env::var_os("DISPATCH_TEST_SLAVE_SUPERVISED").is_none(){
        // The fixture's isolated supervisor adopts and reaps its holder; it does not change this test runner.
        let script=r#"
import ctypes,os,signal,subprocess,sys,time
assert ctypes.CDLL(None,use_errno=True).prctl(36,1,0,0,0)==0
child=subprocess.Popen(sys.argv[1:],start_new_session=True)
try:
    status=child.wait(timeout=45)
finally:
    if child.poll() is None:child.kill();child.wait()
    end=time.monotonic()+5
    while True:
        pids=open('/proc/self/task/'+str(os.getpid())+'/children').read().split()
        if not pids:break
        for pid in pids:
            try:os.kill(int(pid),signal.SIGKILL)
            except ProcessLookupError:pass
        while True:
            try:pid,_=os.waitpid(-1,os.WNOHANG)
            except ChildProcessError:break
            if not pid:break
        assert time.monotonic()<end,'owned fixture descendants did not reap'
        time.sleep(.01)
sys.exit(status)
"#;
        let output=Command::new("/usr/bin/python3").args(["-c",script]).arg(std::env::current_exe().unwrap())
            .args(["--exact","eof::owned_child_exit_is_reported_while_a_descendant_holds_the_terminal","--nocapture"])
            .env("DISPATCH_TEST_SLAVE_SUPERVISED","1").output().unwrap();
        assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
        return
    }
    use std::os::fd::{FromRawFd,OwnedFd};
    let mut app=App::new();let owner=app.root.join("owner-gate");let holder=app.root.join("holder-gate");let ready=app.root.join("holder-pid");
    unsafe extern "C" {fn mkfifo(path:*const std::ffi::c_char,mode:u32)->i32;fn pidfd_open(pid:i32,flags:u32)->i32;}
    for path in [&owner,&holder]{let name=std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();assert_eq!(unsafe{mkfifo(name.as_ptr(),0o600)},0);}
    let mut gate=std::fs::OpenOptions::new().read(true).write(true).open(&owner).unwrap();
    let mut release=std::fs::OpenOptions::new().read(true).write(true).open(&holder).unwrap();
    let quote=|text:&str|format!("'{}'",text.replace('\'',"'\\''"));
    let script=r#"
import os,signal,sys
signal.signal(signal.SIGHUP,signal.SIG_IGN)
a=os.open(sys.argv[1],os.O_RDONLY);b=os.open(sys.argv[2],os.O_RDONLY)
pid=os.fork()
if pid==0:
    os.close(a);os.read(b,1);os._exit(0)
os.close(b)
with open(sys.argv[3]+'.new','w') as ready:ready.write(str(pid))
os.rename(sys.argv[3]+'.new',sys.argv[3])
os.read(a,1);os.write(1,b'owner exited\r\n');os._exit(23)
"#;
    app.call(1,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:0,login:Some(true),command:Some(format!("exec /usr/bin/python3 -c {} {} {} {}",quote(script),quote(owner.to_str().unwrap()),quote(holder.to_str().unwrap()),quote(ready.to_str().unwrap()))),..Default::default()}.encoded());
    let pane=commands::MuxCreate::read_result(&app.result(1)).unwrap().pane;
    app.call(2,commands::MuxProcess::PART,commands::MuxProcess::ID,api::MuxProcessParams{pane}.encoded());
    let process=commands::MuxProcess::read_result(&app.result(2)).unwrap().process.unwrap();
    app.call(3,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:1,pane,grid:None,above:None}.encoded());app.result(3);
    let start=Instant::now();for _ in 0..{if ready.is_file(){break}assert!(start.elapsed()<Duration::from_secs(30));io::wait(&[],Some(10));}
    let pid:i32=std::fs::read_to_string(&ready).unwrap().parse().unwrap();
    assert_eq!(std::fs::read_link(format!("/proc/{pid}/fd/0")).unwrap(),std::fs::read_link(format!("/proc/{}/fd/0",process.pid)).unwrap(),"the descendant holds the owner's actual slave");
    let fd=unsafe{pidfd_open(process.pid as i32,0)};assert!(fd>=0);let exited=unsafe{OwnedFd::from_raw_fd(fd)};
    let fd=unsafe{pidfd_open(pid,0)};assert!(fd>=0);let held=unsafe{OwnedFd::from_raw_fd(fd)};
    gate.write_all(&[1]).unwrap();assert!(io::wait(&[(exited.as_raw_fd(),false)],Some(30_000))[0].0,"the owned process must really exit");
    assert!(!io::wait(&[(held.as_raw_fd(),false)],Some(0))[0].0,"the slave holder is still alive");
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Pty(notify::Pty::State(s))) if s.object==1&&s.final_state.is_some())))else{unreachable!()};
    let Some(Notify::Pty(notify::Pty::State(state)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    assert_eq!((state.state.is_none(),state.final_state.is_some(),state.status),(true,true,Some(23)));
    app.end();assert!(!io::wait(&[(held.as_raw_fd(),false)],Some(0))[0].0,"helper cleanup must not kill the independent descendant");
    release.write_all(&[1]).unwrap();assert!(io::wait(&[(held.as_raw_fd(),false)],Some(30_000))[0].0);
}

/// A borrowed control client can die while its native carrier and every server pane remain alive.
#[cfg(target_os="linux")]
#[test]
fn borrowed_controller_exit_settles_commands_and_helper_close() {
    use std::os::fd::{FromRawFd,OwnedFd};
    unsafe extern "C" {fn pidfd_open(pid:i32,flags:u32)->i32;fn pidfd_send_signal(fd:i32,signal:i32,info:*const std::ffi::c_void,flags:u32)->i32;}
    let mut app=App::new();let directory=std::fs::File::open(&app.root).unwrap();
    struct Server(PathBuf);
    impl Drop for Server {fn drop(&mut self){let _=Command::new(isolation::tool("tmux")).arg("-S").arg(&self.0).args(["kill-server"]).stdout(Stdio::null()).stderr(Stdio::null()).status();}}
    let server=Server(format!("/proc/{}/fd/{}/controller.sock",std::process::id(),directory.as_raw_fd()).into());
    let run=|args:&[&str]|{let output=Command::new(isolation::tool("tmux")).arg("-S").arg(&server.0).args(args).output().unwrap();assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));output.stdout};
    run(&["-f","/dev/null","new-session","-d","-s","fixture","/bin/sh"]);
    run(&["new-window","-t","fixture","/bin/sh"]);
    app.call(1,commands::MuxClaim::PART,commands::MuxClaim::ID,api::MuxClaimParams{kind:api::MuxKind::TMUX,enabled:true,close_launching:false}.encoded());app.result(1);
    app.call(2,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:1,key:api::MuxKey::Backends}.encoded());app.result(2);
    let quote=|s:&str|format!("'{}'",s.replace('\'',"'\\''"));
    app.call(3,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:0,login:Some(true),..Default::default()}.encoded());
    let carrier=api::MuxCreated::decode(&app.result(3)).unwrap().pane;
    app.call(4,commands::MuxProcess::PART,commands::MuxProcess::ID,api::MuxProcessParams{pane:carrier}.encoded());let owner=commands::MuxProcess::read_result(&app.result(4)).unwrap().process.unwrap();
    let fd=unsafe{pidfd_open(owner.pid as i32,0)};assert!(fd>=0);let alive=unsafe{OwnedFd::from_raw_fd(fd)};
    app.call(9,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:4,pane:carrier,grid:None,above:None}.encoded());app.result(9);
    // The pane's login shell has the system PATH: the attach types the tmux that made the server (a host's may differ).
    let tmux=isolation::tool("tmux");
    app.call(10,commands::PtySend::PART,commands::PtySend::ID,api::PtySendParams{object:4,bytes:format!("{} -S {} -CC attach -t fixture\r",quote(tmux.to_str().unwrap()),quote(server.0.to_str().unwrap())).into_bytes()}.encoded());app.result(10);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Backends(b))) if b.backends.backends.iter().any(|b|b.kind==api::MuxKind::TMUX&&b.target.is_some()))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Backends(b)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};let backend=b.backends.backends.iter().find(|b|b.kind==api::MuxKind::TMUX&&b.target.is_some()).unwrap().id;
    app.call(5,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:2,key:api::MuxKey::Backend(api::MuxKeyBackend{id:backend})}.encoded());app.result(5);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==2&&t.tree.sessions.first().is_some_and(|s|s.windows.len()==2)&&t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).all(|p|!p.foreground.is_empty()))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};let mut expected=t.tree.clone();expected.focus=None;
    for pane in expected.sessions.iter_mut().flat_map(|s|&mut s.windows).flat_map(|w|&mut w.panes){pane.foreground.clear();pane.busy=None;}
    let session=&t.tree.sessions[0];let window=session.windows[0].id;let parent=session.id;
    let before=run(&["list-panes","-a","-F","#{pane_id}:#{pane_pid}"]);
    let pid=String::from_utf8(run(&["display-message","-p","#{pid}"])).unwrap().trim().parse::<i32>().unwrap();
    let fd=unsafe{pidfd_open(pid,0)};assert!(fd>=0);let stopped=unsafe{OwnedFd::from_raw_fd(fd)};
    struct Resume(i32);
    impl Drop for Resume {fn drop(&mut self){unsafe{pidfd_send_signal(self.0,18,std::ptr::null(),0);}}}
    let pid=String::from_utf8(run(&["list-clients","-F","#{client_control_mode} #{client_pid}"])).unwrap().lines().find_map(|s|s.strip_prefix("1 ").and_then(|s|s.parse::<i32>().ok())).unwrap();
    let fd=unsafe{pidfd_open(pid,0)};assert!(fd>=0);let client=unsafe{OwnedFd::from_raw_fd(fd)};
    assert_eq!(unsafe{pidfd_send_signal(stopped.as_raw_fd(),19,std::ptr::null(),0)},0);let resume=Resume(stopped.as_raw_fd());
    assert_eq!(unsafe{pidfd_send_signal(client.as_raw_fd(),9,std::ptr::null(),0)},0);
    assert!(io::wait(&[(client.as_raw_fd(),false)],Some(30_000))[0].0,"the actual control client exited");
    app.call(6,commands::MuxMove::PART,commands::MuxMove::ID,api::MuxMoveParams{node:window,parent,before:None,name:Some("Moving".into())}.encoded());
    app.call(7,commands::MuxResize::PART,commands::MuxResize::ID,api::MuxResizeParams{node:window,cols:98,rows:38}.encoded());
    app.call(8,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:3,key:api::MuxKey::Backends}.encoded());app.result(8);
    assert!(!io::wait(&[(alive.as_raw_fd(),false)],Some(0))[0].0,"the carrier shell is still the same live owner");
    drop(resume);
    eprintln!("control client {pid} exited; carrier {} is alive; awaiting Move/Resize results",owner.pid);
    for call in [6,7]{let Envelope::Result(answer)=app.take(|e|matches!(e,Envelope::Result(r) if r.call==call))else{unreachable!()};assert!(matches!(answer.outcome,Outcome::Error(_)),"a dead controller cannot confirm a mutation: {:?}",answer.outcome);}
    app.call(12,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:5,key:api::MuxKey::Backend(api::MuxKeyBackend{id:backend})}.encoded());app.result(12);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==5)))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};let mut actual=t.tree;actual.focus=None;
    for pane in actual.sessions.iter_mut().flat_map(|s|&mut s.windows).flat_map(|w|&mut w.panes){pane.foreground.clear();pane.busy=None;}
    assert_eq!(actual.encoded(),expected.encoded(),"a lost controller preserves its last observed topology offline");
    assert_eq!(run(&["list-panes","-a","-F","#{pane_id}:#{pane_pid}"]),before,"controller loss preserves every server pane");
    let ready=app.root.join("carrier-after-controller");
    app.call(11,commands::PtySend::PART,commands::PtySend::ID,api::PtySendParams{object:4,bytes:format!("printf resumed > {}\n",quote(ready.to_str().unwrap())).into_bytes()}.encoded());app.result(11);
    let start=Instant::now();for _ in 0..{if ready.is_file(){break}assert!(start.elapsed()<Duration::from_secs(30),"the carrier shell no longer accepts input");io::wait(&[],Some(10));}
    assert_eq!(std::fs::read(&ready).unwrap(),b"resumed");
    app.end();assert_eq!(run(&["list-panes","-a","-F","#{pane_id}:#{pane_pid}"]),before,"helper cleanup does not own the tmux server");
}
