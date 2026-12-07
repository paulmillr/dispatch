//! An app that leaves for good (Close::End, upstream's stdio EOF: control.rs `leave`, then the helper exits and its own
//! clients with it) is held by no tmux client: every one ends, so every call it waits on is answered.
use super::*;

/// A session reopened with a client of the helper's own (a restore: no terminal carries it) whose server stopped (SIGSTOP:
/// the command is written, no reply comes): the app's call holds its close until the app leaves, then it is answered
/// with that end. Needs tmux.
#[test]
fn an_app_that_leaves_ends_the_helpers_own_tmux_client_and_its_call_is_answered() {
    if isolation::isolated() { return; }
    let path=isolation::sockets().join(format!("leave-{}",std::process::id()));let path=path.to_str().unwrap().to_owned();
    let tmux=|args:&[&str]|{let out=std::process::Command::new("tmux").args(["-f","/dev/null","-S",&path]).args(args).env_remove("TMUX").output().unwrap();assert!(out.status.success());String::from_utf8(out.stdout).unwrap()};
    let signal=|name:&str,pid:&str|assert!(std::process::Command::new("kill").args([name,pid]).status().unwrap().success());
    tmux(&["new-session","-d","-s","edge"]);
    let pid=tmux(&["display-message","-p","#{pid}"]).trim().to_owned();
    let tape=crate::tape::Tape::default();
    let mut model=mux::Model::new();let mut panes=BTreeMap::new();
    let mut native=Tmux{tape:Some(tape.clone()),initialized:true,program:Some("tmux".into()),..Default::default()};
    let backend=model.backend("tmux:test",mux::Backend{kind:"tmux".into(),label:"tmux".into(),external:true,..Default::default()});
    let mut source=Source::new(backend,"group".into(),None);source.active=false;
    source.endpoint=Some(endpoint::Endpoint::bind(&tape,"test",path.clone(),pid.parse().unwrap()).unwrap());
    source.opening=Some(Opening{session:"$0".into(),started:false,ready:false,error:None});
    native.sources.insert(1<<16,source);
    let mut step=|native:&mut Tmux,model:&mut mux::Model,until:&dyn Fn(&Tmux)->bool|{for _ in 0..1000{native.step(0,model,&mut panes,None).unwrap();if until(native){break}std::thread::sleep(std::time::Duration::from_millis(10));}};
    // Opened, and what the source asks right after (its socket probe, its windows' options) answered.
    step(&mut native,&mut model,&|n|{let s=&n.sources[&(1<<16)];s.opening.as_ref().is_some_and(|o|o.error.is_some()||(o.ready&&s.probe!=0&&s.adapter.completed(s.probe)&&s.adapter.ready()))});
    native.sources.get_mut(&(1<<16)).unwrap().opening=None;
    let source=&native.sources[&(1<<16)];
    let window=model.nodes().iter().find_map(|(&id,n)|(matches!(n.body,Body::Window(_))&&source.adapter.key(id).is_some()).then_some(id)).expect("the session's window");
    signal("-STOP",&pid);
    native.submit(7,1,api::command::Mux::Rename(api::MuxRenameParams{node:window,name:"held".into()}),window,&model,None,None).unwrap();
    step(&mut native,&mut model,&|n|n.sources[&(1<<16)].pending.front().is_some_and(|p|p.line>0));
    let held=native.closing(7);
    native.leave();
    let mut answers=Vec::new();
    step(&mut native,&mut model,&|n|n.finished.iter().any(|(owner,_,_)|*owner==7));
    answers.extend(native.take(7));
    let after=native.closing(7);
    signal("-CONT",&pid);
    for _ in 0..1000{if native.finished(){break}std::thread::sleep(std::time::Duration::from_millis(5));}
    tmux(&["kill-server"]);
    assert_eq!((held,answers,after),(true,vec![(1,api::Outcome::Error("the tmux controller ended; the written command's outcome is uncertain: the app left".into()))],false));
}

/// A restore the app asked for (a retained session reopened) whose server stopped (SIGSTOP: its new client gets no
/// answer) is waiting when the app leaves: the call is answered once with that end and nothing reopens the session, so the
/// app's close and then the helper's finish. Needs tmux.
#[test]
fn an_app_that_leaves_during_a_restore_ends_it_for_good() {
    if isolation::isolated() { return; }
    let path=isolation::sockets().join(format!("leave-restore-{}",std::process::id()));let path=path.to_str().unwrap().to_owned();
    let tmux=|args:&[&str]|{let out=std::process::Command::new("tmux").args(["-f","/dev/null","-S",&path]).args(args).env_remove("TMUX").output().unwrap();assert!(out.status.success());String::from_utf8(out.stdout).unwrap()};
    let signal=|name:&str,pid:&str|assert!(std::process::Command::new("kill").args([name,pid]).status().unwrap().success());
    tmux(&["new-session","-d","-s","edge"]);
    let pid=tmux(&["display-message","-p","#{pid}"]).trim().to_owned();
    let tape=crate::tape::Tape::default();
    let mut model=mux::Model::new();let mut panes=BTreeMap::new();
    let mut native=Tmux{tape:Some(tape.clone()),initialized:true,program:Some("tmux".into()),..Default::default()};
    let backend=model.backend("tmux:test",mux::Backend{kind:"tmux".into(),label:"tmux".into(),external:true,..Default::default()});
    let mut source=Source::new(backend,"group".into(),None);source.active=false;
    source.endpoint=Some(endpoint::Endpoint::bind(&tape,"test",path.clone(),pid.parse().unwrap()).unwrap());
    source.remember(&retained::Selection{node:backend,body:Body::Session(mux::Session{name:"edge".into(),..Default::default()}),target:None,session:"$0".into(),panes:["%0".to_owned()].into()},&mut model);
    let view=*source.retained.views.keys().next().expect("the retained session");
    native.sources.insert(1<<16,source);
    signal("-STOP",&pid);
    native.submit(7,1,api::command::Mux::Detach(api::MuxDetachParams{node:view,detached:false}),view,&model,None,None).unwrap();
    for _ in 0..1000{native.step(0,&mut model,&mut panes,None).unwrap();if native.sources[&(1<<16)].active{break}std::thread::sleep(std::time::Duration::from_millis(10));}
    // Each close pass of the app's part (End): leave, then whether its calls still hold it; the helper's own end follows.
    let (mut answers,mut done)=(Vec::new(),false);
    for _ in 0..300{native.leave();let held=native.closing(7);native.step(0,&mut model,&mut panes,None).unwrap();answers.extend(native.take(7));if !held&&native.finished(){done=true;break}std::thread::sleep(std::time::Duration::from_millis(10));}
    signal("-CONT",&pid);
    for _ in 0..1000{if native.finished(){break}std::thread::sleep(std::time::Duration::from_millis(5));}
    // A restart loop fills the stopped server's listen backlog (connect: EAGAIN), which a later kill-server can meet: cleanup only.
    let _=std::process::Command::new("tmux").args(["-f","/dev/null","-S",&path,"kill-server"]).output();
    assert_eq!((done,answers),(true,vec![(1,api::Outcome::Error("the tmux controller ended before the command was written: the app left".into()))]));
}
