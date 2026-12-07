use super::*;

/// Upstream Herdr rpc.rs pump: one request at a time, a background pane.process_info only when no other request waits.
/// Process inspections queue per pane and start one at a time, only while no other request (an api, query, input, read
/// or process socket) is open; an open event stream is no request, nor is the events.subscribe connection once it
/// replied (upstream moves it from the pending request to the mux's subscription at its reply).
#[test]
fn a_process_inspection_waits_for_every_other_request() {
    let stream=||Job::Stream{watch:1,close:None,connected:true};
    let queued=[3u16,1,2].into_iter().collect::<std::collections::BTreeSet<_>>();
    let cases=[
        vec![],vec![stream()],vec![stream(),Job::Api{replied:false}],vec![stream(),Job::Api{replied:true}],vec![Job::Query{call:1,reply:None}],
        vec![Job::Read{watch:1,reply:None}],vec![Job::Process{pane:7,reply:None}],
    ];
    let got=cases.into_iter().map(|jobs|due(&jobs.into_iter().enumerate().map(|(i,job)|(i as u64,job)).collect(),&queued,None)).collect::<Vec<_>>();
    assert_eq!(got,vec![Some(1),Some(1),None,Some(1),None,None,None]);
    assert_eq!(due(&BTreeMap::new(),&Default::default(),None),None);
}

/// Inspections take turns: each observation queues every pane again, and a server with more panes than one observation
/// has time to inspect still gets each inspected (a herdr with 20 panes: only the first 4 ever were, so an agent
/// in any later pane, a new tab's included, never got a chat).
#[test]
fn every_pane_is_inspected_when_each_observation_queues_them_all_again() {
    let panes=(1u16..=20).collect::<BTreeSet<_>>();
    let (mut queued,mut last,mut seen)=(panes.clone(),None,BTreeSet::new());
    for turn in 0..40 {
        // An observation every three inspections, as 350 ms against about 100 ms each.
        if turn%3==0{queued.extend(panes.iter().copied());}
        let pane=due(&BTreeMap::new(),&queued,last).unwrap();queued.remove(&pane);last=Some(pane);seen.insert(pane);
    }
    assert_eq!(seen,panes);
    assert_eq!(due(&BTreeMap::new(),&[2u16,5,9].into_iter().collect(),Some(5)),Some(9));
    assert_eq!(due(&BTreeMap::new(),&[2u16,5,9].into_iter().collect(),Some(9)),Some(2));
    assert_eq!(due(&BTreeMap::new(),&[2u16].into_iter().collect(),Some(u16::MAX)),Some(2));
}

/// A lost server's model stays (the space shows it disconnected until the user acts), and its source looks no more;
/// it ends, model and all, once another server owns its socket (Controller: as when its reconnect finds the socket
/// changed). LaunchFailures :125 (a VM recording): the lost source's one reconnect found no socket, so the
/// restarted server never ended it and its space outlived the user's close of the new one.
#[test]
fn a_lost_source_still_ends() {
    let tape=Tape::default();let mut model=Model::new();
    let config=Config::new("/herdr".into(),"/".into(),BTreeMap::new(),std::path::Path::new("/home"),None).unwrap();
    let endpoint=Endpoint{path:config.socket.clone(),device:1,inode:2,server:Default::default(),parent:None};
    let backend=model.backend("herdr:1:2",mux::Backend{kind:"herdr".into(),..Default::default()});
    let mut source=Source::new(1,backend,config,endpoint,tape,&mut model,0);
    source.stop(drive::Event::Lost);let lost=(source.lost(),source.active());
    source.end();source.end();
    assert_eq!((lost,source.lost(),source.events.iter().cloned().collect::<Vec<_>>()),((true,false),false,vec![drive::Event::Lost,drive::Event::End]));
}

/// A job's stream is named by its subject and its place among that subject's jobs, never by the token every effect
/// draws: two runs that start the same jobs of each subject in another interleaving (a pane's bytes before or after
/// another's) name each job's sections and request the same.
#[test]
fn a_jobs_stream_is_named_by_its_subject_whatever_else_started_between() {
    let source=||{
        let mut model=Model::new();
        let config=Config::new("/herdr".into(),"/".into(),BTreeMap::new(),std::path::Path::new("/home"),None).unwrap();
        let endpoint=Endpoint{path:config.socket.clone(),device:1,inode:2,server:Default::default(),parent:None};
        let backend=model.backend("herdr:1:2",mux::Backend{kind:"herdr".into(),..Default::default()});
        Source::new(1,backend,config,endpoint,Tape::default(),&mut model,0)
    };
    let run=|order:&[(u64,&str)]|{
        let mut source=source();
        let mut named=order.iter().map(|&(token,subject)|(subject.to_owned(),source.name(token,subject.into()),source.section(token,"auth"))).collect::<Vec<_>>();
        named.sort();named
    };
    let first=run(&[(1,"api"),(2,"process/3"),(3,"read/9"),(4,"process/3"),(5,"api")]);
    let second=run(&[(7,"read/9"),(8,"process/3"),(12,"api"),(13,"api"),(20,"process/3")]);
    assert_eq!(first,second);
    assert_eq!(first[0],("api".into(),"api/1".into(),"native/herdr/1/auth/api/1".into()));
}

/// Leg7 Herdr:297: a pane closes while its subscription is queued. A later
/// healthy snapshot recovers the source, so mux.find must not see the old error.
#[test]
fn a_recovered_subscription_does_not_poison_later_find() {
    let mut model=Model::new();
    let config=Config::new("/herdr".into(),"/".into(),BTreeMap::new(),std::path::Path::new("/home"),None).unwrap();
    let endpoint=Endpoint{path:config.socket.clone(),device:1,inode:2,server:Default::default(),parent:None};
    let backend=model.backend("herdr:1:2",mux::Backend{kind:"herdr".into(),..Default::default()});
    let mut source=Source::new(1,backend,config,endpoint,Tape::default(),&mut model,0);
    // Supply the two initial API jobs' replies directly; no physical sockets.
    source.effects.clear();
    source.events.push_back(drive::Event::Line{token:1,bytes:br#"{"id":"1","error":{"code":"pane_not_found","message":"pane w2:p1 not found"}}"#.to_vec()});
    source.step(0,&mut model).unwrap();
    assert!(!source.ready());
    assert!(source.error.as_ref().unwrap().contains("pane_not_found"));
    source.events.push_back(drive::Event::Line{token:2,bytes:br#"{"id":"2","result":{"type":"session_snapshot","snapshot":{"panes":[],"tabs":[],"workspaces":[],"layouts":[]}}}"#.to_vec()});
    source.step(1,&mut model).unwrap();
    assert!(source.ready());
    assert!(source.error.is_none(),"Recovered source still rejects mux.find: {:?}",source.error);
}

/// HerdrChatIntegrationTests:256: every control received this authenticated
/// shutdown frame, but the cached processes kept Chat active after their death.
#[test]
fn a_server_shutdown_frame_retires_process_authority_but_keeps_the_tree() {
    let mut model=Model::new();
    let config=Config::new("/herdr".into(),"/".into(),BTreeMap::new(),std::path::Path::new("/home"),None).unwrap();
    let endpoint=Endpoint{path:config.socket.clone(),device:1,inode:2,server:Default::default(),parent:None};
    let backend=model.backend("herdr:1:2",mux::Backend{kind:"herdr".into(),..Default::default()});
    let mut source=Source::new(1,backend,config,endpoint,Tape::default(),&mut model,0);
    source.effects.clear();
    let process=process::Snapshot{process:messages::api::SshProcess{pid:31,..Default::default()},tty:1,group:31,foreground:32,parent:30,uid:501};
    for pane in [7,10,12,13]{source.processes.insert(pane,process.clone());}
    // Another client taking one control must not retire the server's chats.
    source.frame(10,br#"{"type":"terminal.closed","reason":"another client took the terminal"}"#,&mut model).unwrap();
    assert!(source.active()&&source.process(10).is_some());
    for pane in [7,10,12,13]{
        source.frame(pane,br#"{"type":"terminal.closed","reason":"server is shutting down"}"#,&mut model).unwrap();
    }
    for pane in [7,10,12,13]{
        assert!(!source.adapter().ended(pane),"A lost server keeps terminal {pane} for reconnect");
        assert!(source.process(pane).is_none(),"An ended terminal cannot keep cached process authority");
    }
    assert!(source.lost()&&!source.active(),"The shutdown retires the whole source");
    assert!(model.node(backend).is_some(),"A lost server retains its last layout for reconnect, not a fabricated clean end");
}

/// LaunchFailures:99: server shutdown is loss of the retained server,
/// not the death of one pane that should disappear in the next topology.
#[test]
fn a_server_shutdown_keeps_panes_reconnectable_and_retires_the_source() {
    let mut model=Model::new();
    let config=Config::new("/herdr".into(),"/".into(),BTreeMap::new(),std::path::Path::new("/home"),None).unwrap();
    let endpoint=Endpoint{path:config.socket.clone(),device:1,inode:2,server:Default::default(),parent:None};
    let backend=model.backend("herdr:1:2",mux::Backend{kind:"herdr".into(),..Default::default()});
    let mut source=Source::new(1,backend,config,endpoint,Tape::default(),&mut model,0);
    source.effects.clear();
    source.frame(7,br#"{"type":"terminal.closed","reason":"server is shutting down"}"#,&mut model).unwrap();
    assert!(!source.adapter().ended(7),"A stopped server must take the disconnected path, not suppress its terminal notice as an exited pane");
    assert!(source.lost()&&!source.active(),"The authenticated shutdown retires the source immediately");
    assert!(model.node(backend).is_some(),"Retain the stopped server for explicit reconnect");
}
