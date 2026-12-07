//! A source's end answers every call it holds exactly once, whatever ended it and however often that failure repeats.
use super::*;

#[test]
fn a_steady_client_takes_the_current_window_size_before_it_sizes_one_window() {
    let mut sized=false;
    assert_eq!(request::grid_commands(true,&mut sized,(120,40),"@2",(50,30)),["refresh-client -C 120x40","refresh-client -C @2:50x30"]);
    assert_eq!(request::grid_commands(true,&mut sized,(120,40),"@2",(60,30)),["refresh-client -C @2:60x30"],"once per client");
    let mut sized=false;
    assert_eq!(request::grid_commands(false,&mut sized,(120,40),"@2",(50,30)),["refresh-client -C @2:50x30"],"without the feature the recorded commands are unchanged");
}

#[test]
fn only_a_first_bound_topology_waits_for_discovery() {
    let mut plain=Tmux::default();
    assert!(!plain.holds_topology(1,100,true),"a client without the feature publishes immediately");
    plain.features(&["topology.bound".into()]);
    assert!(!plain.holds_topology(1,101,true),"a backend that appeared already never waits again");

    let mut phone=Tmux::default();phone.features(&["unknown.future".into(),"topology.bound".into()]);
    assert!(phone.holds_topology(1,100,true));
    assert_eq!(phone.deadline(100),Some(1100));
    assert!(phone.holds_topology(1,1099,true));
    assert!(!phone.holds_topology(1,1099,false),"completed discovery releases the first tree at once");
    assert_eq!(phone.deadline(1099),None);
    assert!(!phone.holds_topology(1,1100,true));
}

#[test]
fn a_bound_topology_times_out_without_leaving_a_busy_deadline() {
    let mut phone=Tmux::default();phone.features(&["topology.bound".into()]);
    assert!(phone.holds_topology(1,100,true));
    assert_eq!(phone.deadline(1100),None,"a closed subscription cannot leave an expired reactor deadline");
    assert!(!phone.holds_topology(1,1100,true),"a stuck discovery cannot hold the tree past one second");
    assert!(phone.holds_topology(2,1100,true),"another backend gets its own bounded first look");
    assert_eq!(phone.deadline(1100),Some(2100));
}

/// A retained source that cannot reopen (no local tmux: the attach was typed over ssh) fails the same way every step:
/// its waiting call is answered once, with that failure, and the restore waiting on it ends with it too.
#[test]
fn a_failure_that_repeats_every_step_answers_each_call_once() {
    let mut model=mux::Model::new();let mut panes=BTreeMap::new();
    let mut tmux=Tmux{tape:Some(crate::tape::Tape::default()),initialized:true,..Default::default()};
    let backend=model.backend("tmux:test",mux::Backend{kind:"tmux".into(),label:"tmux".into(),external:true,..Default::default()});
    let mut source=Source::new(backend,"group".into(),None);source.active=false;
    source.opening=Some(Opening{session:"$0".into(),started:false,ready:false,error:None});
    source.pending.push_back(Pending{owner:7,call:1,start:0,request:api::command::Mux::Rename(api::MuxRenameParams{node:backend,name:"x".into()}),before:Vec::new(),line:0,snapshot:false,error:None,reply:Vec::new(),group:None,selection:None,leaving:false,creating:BTreeSet::new(),creation:None,inspection:None,dismiss:None,cancelled:false,reopened:false});
    tmux.sources.insert(1<<16,source);
    let mut answers=Vec::new();
    for _ in 0..3{tmux.step(0,&mut model,&mut panes,None).unwrap();answers.push(tmux.take(7));}
    let opening=tmux.sources[&(1<<16)].opening.as_ref().and_then(|o|o.error.clone());
    assert_eq!((answers,opening),(vec![vec![(1,api::Outcome::Error("the tmux controller ended before the command was written: tmux is not installed".into()))],Vec::new(),Vec::new()],Some("tmux is not installed".into())));
}

/// A restore takes as many steps as it needs to close the source's earlier client, connect to the server and start its
/// own: a step that has started nothing yet is no end. Source 1 waits for its earlier client to be reaped (that client
/// is not the new one), source 2 for a peer that has not connected (a source no terminal carries has no carrier whose
/// end could be its own); both then open their session. Needs tmux.
#[test]
fn a_restore_that_takes_several_steps_opens_its_session() {
    if isolation::isolated() { return; }
    let path=isolation::sockets().join(format!("restore-{}",std::process::id()));let path=path.to_str().unwrap().to_owned();
    let tmux=|args:&[&str]|{let out=std::process::Command::new("tmux").args(["-f","/dev/null","-S",&path]).args(args).env_remove("TMUX").output().unwrap();assert!(out.status.success());String::from_utf8(out.stdout).unwrap()};
    tmux(&["new-session","-d","-s","edge"]);
    let pid=tmux(&["display-message","-p","#{pid}"]).trim().parse().unwrap();
    let tape=crate::tape::Tape::default();
    let sleep=|section:&str|{let mut command=std::process::Command::new("sleep");command.arg("100");crate::channel::Channel::start(command,tape.clone(),section.into()).unwrap()};
    let mut model=mux::Model::new();let mut panes=BTreeMap::new();
    let mut native=Tmux{tape:Some(tape.clone()),initialized:true,program:Some("tmux".into()),..Default::default()};
    let backend=model.backend("tmux:test",mux::Backend{kind:"tmux".into(),label:"tmux".into(),external:true,..Default::default()});
    for id in [1,2]{
        let mut source=Source::new(backend,"group".into(),None);source.active=false;
        source.endpoint=Some(endpoint::Endpoint::bind(&tape,"test",path.clone(),pid).unwrap());
        source.opening=Some(Opening{session:"$0".into(),started:false,ready:false,error:None});
        if id==1{source.channel=Some(sleep("test/earlier"));}else{source.peer=Some(sleep("test/peer"));}
        native.sources.insert(id<<16,source);
    }
    let start=std::time::Instant::now();
    let mut step=|native:&mut Tmux|{native.step(0,&mut model,&mut panes,None).unwrap();[1,2].map(|id|native.sources[&(id<<16)].opening.as_ref().map(|o|(o.ready,o.error.clone())))};
    let early=step(&mut native);
    let mut peer=native.sources.get_mut(&(2<<16)).unwrap().peer.take().unwrap();peer.begin_close().unwrap();
    for _ in 0..1000{if peer.finished().unwrap(){break}std::thread::sleep(std::time::Duration::from_millis(5));}
    let mut last=early.clone();
    for _ in 0..1000{last=step(&mut native);if last.iter().all(|o|o.as_ref().is_some_and(|(ready,error)|*ready||error.is_some()))||start.elapsed().as_secs()>10{break}std::thread::sleep(std::time::Duration::from_millis(10));}
    for _ in 0..1000{if native.finished(){break}std::thread::sleep(std::time::Duration::from_millis(5));}
    tmux(&["kill-server"]);
    assert_eq!((early,last),([Some((false,None)),Some((false,None))],[Some((true,None)),Some((true,None))]));
}

/// A call its owner cancelled is answered by the owner alone: whatever later ends its command (here the source has
/// ended, after the owner was released) answers no one, and nothing of the owner is left behind.
#[test]
fn a_cancelled_call_leaves_nothing_once_its_owner_is_released() {
    let mut model=mux::Model::new();let mut panes=BTreeMap::new();
    let mut tmux=Tmux{tape:Some(crate::tape::Tape::default()),initialized:true,..Default::default()};
    let backend=model.backend("tmux:test",mux::Backend{kind:"tmux".into(),label:"tmux".into(),external:true,..Default::default()});
    let mut source=Source::new(backend,"group".into(),None);source.active=false;
    tmux.sources.insert(1<<16,source);
    tmux.claim(7,true,false);
    tmux.submit(7,1,api::command::Mux::Rename(api::MuxRenameParams{node:backend,name:"x".into()}),backend,&model,None,None).unwrap();
    let (cancelled,closing)=(tmux.cancel(7,1),tmux.closing(7));
    tmux.release(7);
    tmux.step(0,&mut model,&mut panes,None).unwrap();
    let left=(tmux.finished.iter().map(|(o,c,_)|(*o,*c)).collect::<Vec<_>>(),tmux.sources.values().flat_map(|s|s.pending.iter().chain(&s.held)).map(|p|(p.owner,p.call)).collect::<Vec<_>>(),tmux.finding.len(),tmux.claims.len(),tmux.closed.len());
    assert_eq!((cancelled,closing,left),(true,false,(Vec::new(),Vec::new(),0,0,0)));
}

/// A refused write is the transport's word, not the client's: its client closed its input as it left, and what it said
/// before leaving is still on its stream. A close whose client tmux ended (%exit: the targets are gone) is answered by
/// that verdict, however the helper's write and its read of the stream raced (upstream client.rs refuse).
#[test]
fn a_refused_write_waits_for_the_streams_verdict() {
    let tape=crate::tape::Tape::default();
    let mut command=std::process::Command::new("sh");command.args(["-c","exec 0<&-; printf closed >&2; printf '%%exit\\n'"]);
    let mut channel=crate::channel::Channel::start(command,tape.clone(),"test/client".into()).unwrap();
    // The stream is held unread until the client has closed its input, so the write is refused before the verdict is read.
    channel.reading(false).unwrap();
    for _ in 0..1000{if matches!(channel.step().unwrap(),Some(crate::channel::Event::Stderr(_))){break}std::thread::sleep(std::time::Duration::from_millis(5));}
    channel.send(0,b"kill-window\n".to_vec()).unwrap();
    let mut model=mux::Model::new();let mut panes=BTreeMap::new();
    let mut tmux=Tmux{tape:Some(tape),initialized:true,..Default::default()};
    let backend=model.backend("tmux:test",mux::Backend{kind:"tmux".into(),label:"tmux".into(),external:true,..Default::default()});
    let mut source=Source::new(backend,"group".into(),None);source.channel=Some(channel);
    source.pending.push_back(Pending{owner:7,call:1,start:0,request:api::command::Mux::Kill(api::MuxKillParams{node:backend}),before:Vec::new(),line:1,snapshot:false,error:None,reply:Vec::new(),group:None,selection:None,leaving:false,creating:BTreeSet::new(),creation:None,inspection:None,dismiss:None,cancelled:false,reopened:false});
    tmux.sources.insert(1<<16,source);
    tmux.step(0,&mut model,&mut panes,None).unwrap();
    let mut answers=tmux.take(7);
    if let Some(channel)=&mut tmux.sources.get_mut(&(1<<16)).unwrap().channel{channel.reading(true).unwrap();}
    for _ in 0..1000{if !answers.is_empty(){break}std::thread::sleep(std::time::Duration::from_millis(5));tmux.step(0,&mut model,&mut panes,None).unwrap();answers=tmux.take(7);}
    assert_eq!(answers,vec![(1,api::Outcome::Ok(Vec::new()))]);
}

/// A client tmux ended itself (%exit: its session or server is gone) ended what its waiting calls named: a close is done,
/// any other call names nothing (gone, the app's "expired", never shown), as upstream client.rs finish `exited` answers.
#[test]
fn what_a_client_that_tmux_ended_held_is_gone() {
    let tape=crate::tape::Tape::default();
    let mut command=std::process::Command::new("sh");command.args(["-c","printf '%%exit\\n'"]);
    let channel=crate::channel::Channel::start(command,tape.clone(),"test/client".into()).unwrap();
    let mut model=mux::Model::new();let mut panes=BTreeMap::new();
    let mut tmux=Tmux{tape:Some(tape),initialized:true,..Default::default()};
    let backend=model.backend("tmux:test",mux::Backend{kind:"tmux".into(),label:"tmux".into(),external:true,..Default::default()});
    let mut source=Source::new(backend,"group".into(),None);source.channel=Some(channel);
    for (call,request) in [(1,api::command::Mux::Kill(api::MuxKillParams{node:backend})),(2,api::command::Mux::Resize(api::MuxResizeParams{node:backend,cols:80,rows:24}))]{
        source.pending.push_back(Pending{owner:7,call,start:0,request,before:Vec::new(),line:1,snapshot:false,error:None,reply:Vec::new(),group:None,selection:None,leaving:false,creating:BTreeSet::new(),creation:None,inspection:None,dismiss:None,cancelled:false,reopened:false});
    }
    tmux.sources.insert(1<<16,source);
    let mut answers=Vec::new();
    for _ in 0..1000{tmux.step(0,&mut model,&mut panes,None).unwrap();answers.extend(tmux.take(7));if answers.len()==2{break}std::thread::sleep(std::time::Duration::from_millis(5));}
    assert_eq!(answers,vec![(1,api::Outcome::Ok(Vec::new())),(2,api::Outcome::Gone)]);
}


/// Upstream core/src/dispatch/features.test.rs version vectors, shared by both real multiplexer queries.
#[test]
fn multiplexer_versions_come_from_the_first_lines_last_word(){
    let version=super::super::herdr::availability::version;
    assert_eq!(version(b"tmux 3.7c\n").as_deref(),Some("3.7c"));
    assert_eq!(version(b"herdr 0.9.3\nextra").as_deref(),Some("0.9.3"));
    assert_eq!(version(b"usage: nothing"),None);
    assert_eq!(version(b""),None);
}

/// A backend with several attached sessions has a control client (source) for each: a request goes to the one that
/// knows its node; only with none knowing it, the first.
#[test]
fn a_request_goes_to_the_source_that_knows_its_node() {
    assert_eq!(route(&[(1,false),(2,true),(3,false)]),Some(2));
    assert_eq!(route(&[(1,false),(2,false)]),Some(1));
    assert_eq!(route(&[]),None);
}

/// Pane history returned by capture-pane can itself contain a previous control stream. Only an actual notification,
/// outside a reply block, ends this controller; a restored session seen live had a literal %exit in its scrollback.
#[test]
fn captured_control_lines_do_not_end_the_current_controller() {
    let mut model=mux::Model::new();let mut panes=BTreeMap::new();
    let backend=model.backend("tmux:test",mux::Backend{kind:"tmux".into(),..Default::default()});
    let mut source=Source::new(backend,"group".into(),None);let tape=crate::tape::Tape::default();
    Tmux::receive(1,&mut source,b"%begin 1 2 0\nold screen\n%exit\n%sessions-changed\n%paste-buffer-changed old-buffer\n%end 1 2 0\n",&tape,&mut model,&mut panes).unwrap();
    assert!(source.active,"capture-pane reply text is not this controller's exit");
    assert!(!source.sessions_changed,"reply text cannot trigger a session rescan");
    assert!(source.clipboard.is_empty(),"reply text cannot trigger a clipboard read");
    Tmux::receive(1,&mut source,b"%exit\n",&tape,&mut model,&mut panes).unwrap();
    assert!(!source.active,"a real control notification still ends the controller");
}
