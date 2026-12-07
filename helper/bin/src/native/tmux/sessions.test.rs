//! `%sessions-changed` on a backend opened by its server: sessions made since are attached, once (upstream 
//! open.test.rs).
use super::*;

/// A server opened by its socket (a reconnect, the phone's open) attaches a session started later outside Dispatch;
/// one the backend had (ended, or detached by the app) is never attached again. Needs tmux.
#[test]
fn a_session_made_later_is_attached_once_and_known_ones_never_again() {
    if isolation::isolated() { return; }
    let path=isolation::sockets().join(format!("later-{}",std::process::id()));let path=path.to_str().unwrap().to_owned();
    let tmux=|args:&[&str]|{let out=std::process::Command::new("tmux").args(["-f","/dev/null","-S",&path]).args(args).env_remove("TMUX").output().unwrap();assert!(out.status.success(),"{args:?}");String::from_utf8(out.stdout).unwrap()};
    tmux(&["new-session","-d","-s","first"]);
    let pid=tmux(&["display-message","-p","#{pid}"]).trim().parse().unwrap();
    let tape=crate::tape::Tape::default();
    let mut model=mux::Model::new();let mut panes=BTreeMap::new();
    let mut native=Tmux{tape:Some(tape.clone()),initialized:true,program:Some("tmux".into()),..Default::default()};
    let endpoint=endpoint::Endpoint::bind(&tape,"test",path.clone(),pid).unwrap();
    native.find(7,1,&endpoint.key(&endpoint.identity())).unwrap();
    let shown=|native:&Tmux|native.sources.values().filter(|s|s.active).filter_map(|s|s.adapter.native_session().map(str::to_owned)).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>();
    let mut step=|native:&mut Tmux,model:&mut mux::Model,until:&dyn Fn(&Tmux)->bool|{for _ in 0..1000{native.step(0,model,&mut panes,None).unwrap();if until(native){return true}std::thread::sleep(std::time::Duration::from_millis(10));}false};
    assert!(step(&mut native,&mut model,&|n|n.finished.iter().any(|(owner,_,_)|*owner==7)));
    assert!(matches!(native.take(7).as_slice(),[(1,api::Outcome::Ok(_))]));
    assert_eq!(shown(&native),["$0"]);
    tmux(&["new-session","-d","-s","later"]);
    assert!(step(&mut native,&mut model,&|n|shown(n).contains(&"$1".to_owned())),"a session started outside Dispatch shows: {:?}",shown(&native));
    assert!(step(&mut native,&mut model,&|n|n.finding.is_empty()&&n.scans.is_empty()),"the rescan settles");
    // An ended session stays gone; one started after it shows, and none gets a second client.
    tmux(&["kill-session","-t","later"]);
    tmux(&["new-session","-d","-s","third"]);
    assert!(step(&mut native,&mut model,&|n|shown(n).contains(&"$2".to_owned())),"{:?}",shown(&native));
    assert_eq!(shown(&native),["$0","$2"]);
    assert_eq!(native.attached.values().flatten().cloned().collect::<Vec<_>>(),["$0","$1","$2"],"each had a client, none again");
    tmux(&["kill-server"]);
    native.leave();
    for _ in 0..1000{native.step(0,&mut model,&mut panes,None).unwrap();if native.finished(){break}std::thread::sleep(std::time::Duration::from_millis(5));}
}

/// A typed `tmux -CC` (a claimed stream: a terminal carries it) shows its own session only, and a backend with no client
/// of the helper's own running has none to hear the notification on.
#[test]
fn claimed_streams_and_backends_without_a_running_client_of_their_own_are_not_rescanned() {
    let mut model=mux::Model::new();
    let backend=model.backend("tmux:test",mux::Backend{kind:"tmux".into(),label:"tmux".into(),external:true,..Default::default()});
    let mut native=Tmux::default();
    native.sources.insert(1<<16,Source::new(backend,"group".into(),Some(3)));
    assert_eq!(native.scannable(backend),None,"claimed");
    native.sources.insert(1<<16,Source::new(backend,"group".into(),None));
    assert_eq!(native.scannable(backend),None,"no endpoint, no client of its own");
    native.sources.get_mut(&(1<<16)).unwrap().sessions_changed=true;
    native.rescan();
    assert!(native.scans.is_empty()&&native.finding.is_empty()&&!native.sources[&(1<<16)].sessions_changed,"the notification is taken, nothing lists");
}
