//! An item's end is that item's, never the helper's (user: "program ends is not crash. process killed is not crash
//! (pane ended). read/write fail - is not crash if happens because of first two. command is not found is not crash.
//! terminal control calls fails is also not crash"). Each test ends one item, then shows the item reports it, every
//! call on it is answered, the helper keeps serving, and its own end is still a success.
use super::*;

/// The native backend's session: where a test's panes go.
fn session(app:&mut App)->u16 {
    app.call(901,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:901,key:api::MuxKey::Backends}.encoded());app.result(901);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Backends(_))))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Backends(b)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let native=b.backends.backends.iter().find(|b|b.kind==api::MuxKind::NATIVE).unwrap().id;
    app.call(902,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:902,key:api::MuxKey::Backend(api::MuxKeyBackend{id:native})}.encoded());app.result(902);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==902&&!t.tree.sessions.is_empty())))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    t.tree.sessions[0].id
}

/// Any answer to `id`, its outcome.
fn outcome(app:&mut App,id:u64)->Outcome {
    let Envelope::Result(answer)=app.take(|e|matches!(e,Envelope::Result(r) if r.call==id))else{unreachable!()};answer.outcome
}

/// The helper still serves: a new call is answered.
fn serving(app:&mut App,id:u64) {
    app.call(id,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:id as u32,key:api::MuxKey::Backends}.encoded());app.result(id);
}

/// A pane's end as its view says it: its final state and status.
fn ended(app:&mut App,object:u32)->Option<i32> {
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Pty(notify::Pty::State(s))) if s.object==object&&s.final_state.is_some())))else{unreachable!()};
    let Some(Notify::Pty(notify::Pty::State(state)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    assert!(state.state.is_none());state.status
}

/// A killed pane ends with no exit code; writing to it, sizing it (a terminal control call) and asking for its process
/// are answered (an error, or gone: what the call names ended), and the helper goes on.
#[test]
fn a_killed_pane_ends_and_calls_on_it_are_answered() {
    let mut app=App::new();let parent=session(&mut app);
    app.call(1,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent,command:Some(script("exec sleep 1000")),..Default::default()}.encoded());
    let pane=commands::MuxCreate::read_result(&app.result(1)).unwrap().pane;
    app.call(2,commands::MuxProcess::PART,commands::MuxProcess::ID,api::MuxProcessParams{pane}.encoded());
    let pid=commands::MuxProcess::read_result(&app.result(2)).unwrap().process.unwrap().pid;
    app.call(3,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:1,pane,grid:None,above:None}.encoded());app.result(3);
    unsafe extern "C" {fn kill(pid:i32,signal:i32)->i32;}
    assert_eq!(unsafe{kill(pid as i32,9)},0);
    assert_eq!(ended(&mut app,1),None);
    app.call(4,commands::PtySend::PART,commands::PtySend::ID,api::PtySendParams{object:1,bytes:b"after\n".to_vec()}.encoded());
    app.call(5,commands::MuxResize::PART,commands::MuxResize::ID,api::MuxResizeParams{node:pane,cols:100,rows:30}.encoded());
    app.call(6,commands::MuxProcess::PART,commands::MuxProcess::ID,api::MuxProcessParams{pane}.encoded());
    let answers=[4,5,6].map(|id|matches!(outcome(&mut app,id),Outcome::Ok(_)|Outcome::Error(_)|Outcome::Gone));
    assert_eq!(answers,[true;3]);
    serving(&mut app,7);app.end();
}

/// A pane the helper stops while its terminal still gets output (a program the killed one started keeps writing):
/// Darwin's exit of a session leader waits until its terminal's output is read, so the helper keeps reading a
/// stopping pane until it is reaped; the helper's own end (which stops every pane) still comes, and is a success.
#[test]
fn a_stopped_pane_whose_terminal_still_gets_output_ends() {
    let mut app=App::new();let parent=session(&mut app);
    app.call(1,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent,command:Some(script("yes dispatch & exec sleep 1000")),..Default::default()}.encoded());
    app.result(1);serving(&mut app,2);app.end();
}

/// A pane whose command is not found ends as its shell says (127), never starts (its create fails), or ends before its
/// view opens (an ended pane nobody views closes, so the open is answered "not known"); either way the helper goes on.
#[test]
fn a_pane_whose_command_is_not_found_ends_alone() {
    let mut app=App::new();let parent=session(&mut app);
    app.call(1,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent,command:Some("dispatch-no-such-command-anywhere".into()),..Default::default()}.encoded());
    match outcome(&mut app,1) {
        Outcome::Ok(bytes)=>{
            let pane=commands::MuxCreate::read_result(&bytes).unwrap().pane;
            app.call(2,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:1,pane,grid:None,above:None}.encoded());
            match outcome(&mut app,2) {
                Outcome::Ok(_)=>assert_eq!(ended(&mut app,1),Some(127)),
                other=>assert_eq!(other,Outcome::Error("the native pane is not known".into())),
            }
        }
        other=>assert!(matches!(other,Outcome::Error(_)),"{other:?}"),
    }
    serving(&mut app,3);app.end();
}

/// A pane's program that ends while the app still writes to it: the writes after its end are answered.
#[test]
fn writes_after_a_programs_end_are_answered() {
    let mut app=App::new();let parent=session(&mut app);
    app.call(1,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent,command:Some(script("exec /bin/sh")),..Default::default()}.encoded());
    let pane=commands::MuxCreate::read_result(&app.result(1)).unwrap().pane;
    app.call(2,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:1,pane,grid:None,above:None}.encoded());app.result(2);
    app.call(3,commands::PtySend::PART,commands::PtySend::ID,api::PtySendParams{object:1,bytes:b"exit 5\n".to_vec()}.encoded());
    for id in 4..40u64 {app.call(id,commands::PtySend::PART,commands::PtySend::ID,api::PtySendParams{object:1,bytes:vec![b'x';4096]}.encoded());}
    assert_eq!(ended(&mut app,1),Some(5));
    for id in 3..40u64 {assert!(matches!(outcome(&mut app,id),Outcome::Ok(_)|Outcome::Error(_)));}
    serving(&mut app,40);app.end();
}

/// An owned tmux control client whose server is killed: it prints `%exit`, and the next control write gets EPIPE. The
/// tmux backend's calls are answered, and the helper goes on and ends well.
#[test]
fn an_owned_tmux_control_client_that_ends_is_its_backends_end() {
    let mut app=App::new();
    let quote=|s:&str|format!("'{}'",s.replace('\'',"'\\''"));
    let directory=std::fs::File::open(&app.root).unwrap();
    let socket=socket_in(&app.root,&directory,"ended.sock").into_os_string().into_string().unwrap();
    struct Server(String);
    impl Drop for Server {fn drop(&mut self){let _=Command::new(isolation::tool("tmux")).args(["-S",&self.0,"kill-server"]).stdout(Stdio::null()).stderr(Stdio::null()).status();}}
    let server=Server(socket);
    let parent=session(&mut app);
    app.call(1,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent,command:Some(script(&format!("tmux -S {0} -f /dev/null new-session -d -s fixture /bin/sh; tmux -S {0} -CC attach -t fixture; exec /bin/sh",quote(&server.0)))),..Default::default()}.encoded());
    let carrier=api::MuxCreated::decode(&app.result(1)).unwrap().pane;
    app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==902&&t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).any(|p|p.id==carrier&&p.foreground.iter().any(|p|p.name=="tmux")))));
    app.call(2,commands::MuxClaim::PART,commands::MuxClaim::ID,api::MuxClaimParams{kind:api::MuxKind::TMUX,enabled:true,close_launching:false}.encoded());app.result(2);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Backends(b))) if b.backends.backends.iter().any(|b|b.kind==api::MuxKind::TMUX&&b.target.is_some()))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Backends(b)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let backend=b.backends.backends.iter().find(|b|b.kind==api::MuxKind::TMUX&&b.target.is_some()).unwrap().id;
    app.call(3,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:3,key:api::MuxKey::Backend(api::MuxKeyBackend{id:backend})}.encoded());app.result(3);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==3&&t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).any(|p|!p.foreground.is_empty()))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};let window=t.tree.sessions[0].windows[0].id;
    // Detach and restore: the restored view is served by a control client this helper owns (its own channel).
    app.call(4,commands::MuxDetach::PART,commands::MuxDetach::ID,api::MuxDetachParams{node:window,detached:true}.encoded());app.result(4);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==3&&!t.tree.detached.is_empty())))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    app.call(5,commands::MuxDetach::PART,commands::MuxDetach::ID,api::MuxDetachParams{node:t.tree.detached[0].id,detached:false}.encoded());app.result(5);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==3&&t.tree.detached.is_empty()&&t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).any(|p|!p.foreground.is_empty()))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let restored=t.tree.sessions[0].windows[0].id;
    // The server ends under both clients: what the owned one held or gets after names nothing (gone, upstream client.rs
    // finish `exited`).
    assert!(Command::new(isolation::tool("tmux")).args(["-S",&server.0,"kill-server"]).status().unwrap().success());
    for id in 6..12u64 {app.call(id,commands::MuxRename::PART,commands::MuxRename::ID,api::MuxRenameParams{node:restored,name:format!("after {id}")}.encoded());}
    for id in 6..12u64 {assert!(matches!(outcome(&mut app,id),Outcome::Gone));}
    serving(&mut app,12);drop(server);app.end();
}

/// A pane whose program traps the hangup (`trap TRAP HUP`): it is ready once its `ready` file exists. Its pid, and
/// pane, its pid, and the file its trap writes.
fn trapping(app:&mut App,id:u64,trap:&str)->(u16,u32,PathBuf) {
    let parent=session(app);
    let (ready,done)=(app.root.join(format!("ready-{id}")),app.root.join(format!("done-{id}")));
    let quote=|s:&str|format!("'{}'",s.replace('\'',"'\\''"));
    let trap=trap.replace("DONE",&quote(done.to_str().unwrap()));
    app.call(id,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent,command:Some(script(&format!("trap {} HUP; : > {}; while :; do sleep 1; done",quote(&trap),quote(ready.to_str().unwrap())))),..Default::default()}.encoded());
    let pane=commands::MuxCreate::read_result(&app.result(id)).unwrap().pane;
    app.call(id+1,commands::MuxProcess::PART,commands::MuxProcess::ID,api::MuxProcessParams{pane}.encoded());
    let pid=commands::MuxProcess::read_result(&app.result(id+1)).unwrap().process.unwrap().pid;
    assert!((0..600).any(|_|{std::thread::sleep(Duration::from_millis(50));ready.exists()}),"the pane's trap was never installed");
    (pane,pid,done)
}

/// Whether `pid` is gone within `limit` (it was reaped: a zombie still answers signal 0).
fn gone(pid:u32,limit:Duration)->bool {
    let start=Instant::now();
    for _ in 0.. {if unsafe{kill(pid as i32,0)}!=0{return true}if start.elapsed()>=limit{return false}std::thread::sleep(Duration::from_millis(10));}
    unreachable!()
}

/// Closing a pane hangs it up, as upstream's terminal close (2dc162c9 multiplexers/native terminal.rs:253, core
/// system/native.rs:723: SIGHUP to its foreground group and its child): its program gets to do its exit work (a login
/// says its bye, a shell saves its history), and the helper serves meanwhile (the program's end is reaped later; a
/// dying login needs its local to hand its route over). The close itself answers at once.
#[test]
fn a_closed_pane_is_hung_up_and_does_its_exit_work_while_the_helper_serves() {
    let mut app=App::new();
    let (pane,pid,done)=trapping(&mut app,1,"sleep 1; : > DONE; exit 0");
    app.call(4,commands::MuxKill::PART,commands::MuxKill::ID,api::MuxKillParams{node:pane}.encoded());
    let killed=outcome(&mut app,4);
    serving(&mut app,5);
    let working=!done.exists();
    assert_eq!((killed,working,gone(pid,Duration::from_secs(10)),done.exists()),(Outcome::Ok(Vec::new()),true,true,true));
    serving(&mut app,6);app.end();
}

/// The helper's end hangs up its panes and gives them a moment (upstream RETIREMENT_GRACE, 700 ms) to finish their
/// exit work before it ends what is left, as upstream retirement (2dc162c9 core/src/system.rs drop; its
/// system/retire.test.rs).
#[test]
fn the_helpers_end_lets_a_hung_up_pane_finish_its_exit_work() {
    let mut app=App::new();
    let (_,pid,done)=trapping(&mut app,1,"sleep 0.3; : > DONE; exit 0");
    app.end();
    assert_eq!((done.exists(),gone(pid,Duration::from_secs(1))),(true,true));
}

/// A pane that ignores the hangup is still ended by the helper's end, once that moment has passed.
#[test]
fn the_helpers_end_still_ends_a_pane_that_ignores_hangup() {
    let mut app=App::new();
    let (_,pid,_)=trapping(&mut app,1,"");
    let start=Instant::now();app.end();let elapsed=start.elapsed();
    assert_eq!((elapsed>=Duration::from_millis(700),gone(pid,Duration::from_secs(1))),(true,true),"{elapsed:?}");
}

/// Killing a detached pane (as a login's) answers once it is hung up, as upstream's close (2dc162c9
/// multiplexers/native/src/mux.rs `close`: the terminal hung up, its waiters expired, then the answer): never after its
/// program's end, which is still reaped later. Its program here does its exit work after the answer.
#[test]
fn a_killed_detached_pane_answers_at_once_and_its_program_is_reaped_later() {
    let mut app=App::new();let parent=session(&mut app);
    let (ready,done)=(app.root.join("ready"),app.root.join("done"));
    let quote=|s:&str|format!("'{}'",s.replace('\'',"'\\''"));
    let trap=format!("sleep 1; : > {}; exit 0",quote(done.to_str().unwrap()));
    app.call(1,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent,detached:true,command:Some(script(&format!("trap {} HUP; : > {}; while :; do sleep 1; done",quote(&trap),quote(ready.to_str().unwrap())))),..Default::default()}.encoded());
    let pane=commands::MuxCreate::read_result(&app.result(1)).unwrap().pane;
    app.call(2,commands::MuxProcess::PART,commands::MuxProcess::ID,api::MuxProcessParams{pane}.encoded());
    let pid=commands::MuxProcess::read_result(&app.result(2)).unwrap().process.unwrap().pid;
    assert!((0..600).any(|_|{std::thread::sleep(Duration::from_millis(50));ready.exists()}),"the pane's trap was never installed");
    app.call(3,commands::MuxKill::PART,commands::MuxKill::ID,api::MuxKillParams{node:pane}.encoded());
    let killed=outcome(&mut app,3);
    // At the answer the hung-up program is still doing its exit work.
    let working=(!done.exists(),unsafe{kill(pid as i32,0)}==0);
    assert_eq!((killed,working,gone(pid,Duration::from_secs(10)),done.exists()),(Outcome::Ok(Vec::new()),(true,true),true,true));
    serving(&mut app,4);app.end();
}
