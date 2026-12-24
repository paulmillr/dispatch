use super::*;

/// A cancelled call needs no answer: cancel drops that call from every kind of waiter (accepted request, queued and
/// running find, finished result), so it can no longer hold its owner's close; another owner's same call number stays.
#[test]
fn a_cancelled_call_no_longer_holds_its_owner() {
    let tape=Tape::default();
    let mut herdr=Controller::new(crate::native::Startup::new(tape.clone()),PathBuf::new(),tape,PathBuf::new());
    for owner in [1,2]{
        herdr.find(owner,1,"",0).unwrap();
        herdr.pending.insert(owner*10,(owner,2));
        herdr.completed.push((owner,3,Ok(Vec::new())));
    }
    herdr.finding=Some(Finding{job:None,registration:None,key:"herdr/other".into(),binding:None,create:None,created:false,result:None,waiters:vec![(1,4),(2,4)]});
    let cancelled=(1..=5).map(|call|herdr.cancel(1,call)).collect::<Vec<_>>();
    assert_eq!((cancelled,herdr.closing(1),herdr.closing(2),herdr.take(1),herdr.take(2)),(vec![true,true,true,true,false],false,true,Vec::new(),vec![(3,Ok(Vec::new()))]));
}

/// A pane's first attach starts at the grid its opener's view shows (pty.open's grid), not herdr's own size for it,
/// as upstream's attach carried the view's size (HerdrTests testRemoteStreamResetRenegotiatesTheCurrentViewport: herdr's
/// 120x40 after the launcher released it, while the app's view was 129x38); a pane no view sized keeps herdr's.
#[test]
fn a_panes_first_attach_starts_at_its_openers_grid() {
    let tape=Tape::default();
    let mut herdr=Controller::new(crate::native::Startup::new(tape.clone()),PathBuf::new(),tape,PathBuf::new());
    herdr.viewport(6,129,38);
    assert_eq!((size(&herdr.viewports,6,(120,40)),size(&herdr.viewports,7,(120,40))),((129,38),(120,40)));
}

/// A pane's viewport has one setter, mux.resize's and pty.open's grid alike, and one check: a size herdr cannot draw
/// (0, or past 4096) is refused and leaves the attach size as it was (a zero-width attach gets frames herdr's adapter
/// rejects, so its control would retry at that size forever).
#[test]
fn a_viewport_herdr_cannot_draw_is_refused_and_changes_nothing() {
    let tape=Tape::default();
    let mut herdr=Controller::new(crate::native::Startup::new(tape.clone()),PathBuf::new(),tape,PathBuf::new());
    let tried=[(0,0),(0,38),(129,0),(4097,38),(129,38),(4096,1)].map(|(cols,rows)|(herdr.viewport(6,cols,rows).is_ok(),size(&herdr.viewports,6,(120,40))));
    assert_eq!(tried,[(false,(120,40)),(false,(120,40)),(false,(120,40)),(false,(120,40)),(true,(129,38)),(true,(4096,1))]);
}

/// What a pane shows before herdr draws it is the size its attach starts at, as upstream's decoder starts at its
/// attach's (Controller::new): in trial 4c517182 HerdrTests testRemoteStreamResetRenegotiatesTheCurrentViewport opened
/// pane 6 at 129x38 and herdr attached it there, but the open's first states were at herdr's own 120x40 (its
/// snapshot's) until herdr's first frame, and the test took that for the view's grid. A pane with no viewport keeps
/// herdr's size.
#[test]
fn a_pane_herdr_has_not_drawn_shows_its_viewport() {
    let tape=Tape::default();
    let mut herdr=Controller::new(crate::native::Startup::new(tape.clone()),PathBuf::new(),tape,PathBuf::new());
    let mut panes=BTreeMap::from([6,7].map(|pane|(pane,crate::native::Pane::external(String::new(),120,40))));
    herdr.viewport(6,129,38).unwrap();
    herdr.show(&mut panes);
    let sizes=panes.values().map(|pane|(pane.term.frame().display.cols,pane.term.frame().display.rows)).collect::<Vec<_>>();
    assert_eq!(sizes,[(129,38),(120,40)]);
}

/// Input typed while another client has the terminal (herdr ended the attach itself) is that client's turn: dropped
/// whenever it comes, never held for an attempt, which could attach after the turn ended and replay it
/// (HerdrIntegrationTests testLaunchFailuresAliasesServerRestartAndEmptySession :93: an attempt started
/// for the held keys attached after the release and wrote SHOULD_NOT_RUN). Input held after a failed attach is kept,
/// and starts an attempt at once when it grew past what the last attempt held; otherwise the backoff decides.
#[test]
fn input_during_another_clients_turn_is_dropped_and_held_input_otherwise() {
    let retry=|turn,held|Retry{at:10,down:true,turn,held};
    let cases=[(retry(true,0),5,9),(retry(true,0),5,10),(retry(true,5),5,9),(retry(false,0),5,9),(retry(false,5),5,9),(retry(false,5),5,10),(retry(false,5),0,9)];
    let got=cases.map(|(retry,queued,now)|retry.input(queued,now));
    assert_eq!(got,[(5,false),(5,true),(5,false),(0,true),(0,false),(0,true),(0,false)]);
}

/// An attach this side ended (its control closing: the pane's view went away) is not another client's turn, though
/// herdr answers the close with a terminal.closed frame as it does when another client takes the terminal: input typed
/// after it is held for the next attach, not dropped. Only herdr ending an attach itself starts a turn; a failed attach
/// holds its input for the retry. HostNativeIntegrationTests testSSHInsideHerdrSplitPreservesStableTerminalAndRestoresGeometry
/// :387: the app reopened the pane's view right after the SSH login, its old attach was closed, herdr's
/// "detached" frame was taken for a turn, and the "exit" typed next was dropped.
#[test]
fn an_attach_this_side_ended_is_never_another_clients_turn() {
    let cases=[(false,false),(true,false),(false,true),(true,true)];
    let got=cases.map(|(ours,failed)|{let retry=Retry::ended(10,5,ours,failed);(retry.at,retry.down,retry.turn,retry.held)});
    assert_eq!(got,[(10,true,true,5),(10,true,false,5),(10,true,false,5),(10,true,false,5)]);
}

/// Herdr frames paint cells, not the program's input modes. A paste followed immediately by Enter must remain
/// an explicit paste then a key even when UDP delivers both calls in one pass (SSHLinuxIntegrationTests :457).
#[test]
fn a_herdr_frontend_keeps_paste_distinct_from_a_following_enter() {
    let tape=Tape::default();
    let mut herdr=Controller::new(crate::native::Startup::new(tape.clone()),PathBuf::new(),tape,PathBuf::new());
    let mut panes=BTreeMap::from([(6,crate::native::Pane::external(String::new(),120,40))]);
    herdr.viewport(6,129,38).unwrap();
    herdr.show(&mut panes);
    let pane=panes.get_mut(&6).unwrap();
    // A renderer-only frame has no application input-mode escapes, as Herdr's captured terminal.frame.
    let _=pane.term.feed(b"\x1b[?2026h\x1b[H> \x1b[?2026l");
    let input=[term::paste(b"/quit",&pane.term.frame().display.modes),b"\r".to_vec()].concat();
    assert_eq!(input,b"\x1b[200~/quit\x1b[201~\r");
    let version=pane.term.version();
    herdr.show(&mut panes);
    assert_eq!(panes[&6].term.version(),version,"unchanged frontend modes must not trigger another state update");
}

/// A sender's timing need not survive UDP: raw keys before a paste drain first; its Enter waits for the API reply.
#[test]
fn a_paste_and_adjacent_keys_keep_their_input_order() {
    assert_eq!(input(b"keys\x1b[200~/quit\x1b[201~\r").unwrap(),(4,None));
    assert_eq!(input(b"\x1b[200~/quit\x1b[201~\r").unwrap(),(17,Some("/quit")));
    assert_eq!(input(b"\r").unwrap(),(1,None));
    assert_eq!(input(b"\x1b[200~partial").unwrap(),(0,None));
    assert_eq!(input(b"\x1b[200~\x1b[201~\r").unwrap(),(12,Some("")));
    let mut bytes=vec![b'k';262_143];bytes.extend_from_slice(b"\x1b[200~/quit\x1b[201~\r");
    assert_eq!(input(&bytes).unwrap(),(262_143,None),"a raw write must not split the paste's framing at its size limit");
}

#[test]
fn a_paste_split_across_raw_calls_is_confirmed_once_before_its_following_key() {
    let mut pane=crate::native::Pane::external(String::new(),120,40);
    pane.input(10,1,b"\x1b[200~/qu".to_vec());
    pane.input(10,2,b"it\x1b[201~".to_vec());
    pane.input(10,3,b"\r".to_vec());
    let paste=Paste{pane:6,raw:17,source:10,call:1};
    paste.confirm(&mut pane).unwrap();
    assert_eq!(pane.queue.iter().copied().collect::<Vec<_>>(),b"\r");
    assert_eq!(pane.written.get(&10),Some(&2));
    paste.confirm(&mut pane).unwrap();
    assert_eq!(pane.remaining(10,3),Some(1),"a repeated or late completion cannot consume the next key");
}

/// A lost paste reply cannot be retried safely, nor can its following Enter or paste execute without it.
#[test]
fn a_failed_paste_retires_its_following_inputs_without_claiming_they_were_written() {
    let mut pane=crate::native::Pane::external(String::new(),120,40);
    pane.input(10,1,b"\x1b[200~/quit\x1b[201~".to_vec());
    pane.input(10,2,b"\r".to_vec());
    pane.input(10,3,b"\x1b[200~next\x1b[201~".to_vec());
    let error=mux::control::Failure{code:"uncertain".into(),message:"Herdr input closed before its reply.".into()};
    let mut replies=Vec::new();
    failed_paste(&mut pane,10,1,&error,&mut replies).unwrap();
    assert!(pane.queue.is_empty());
    assert!(pane.written.is_empty());
    assert_eq!(replies.into_iter().map(|(owner,call,result)|(owner,call,result.unwrap_err().code)).collect::<Vec<_>>(),[(10,2,"uncertain".into()),(10,3,"uncertain".into())]);
}

/// A retry that fails again the same way shows the notice already on the screen: the terminal does not change (its
/// readers, agent discovery among them, have nothing new). Another reason, or a screen that changed since, shows it again.
#[test]
fn a_failing_retry_does_not_write_the_same_notice_again() {
    let mut pane = Pane::showing(term::Term::new(term::Config { cols: 40, rows: 3, ..Default::default() }));
    let mut notices = BTreeMap::new();
    disconnected(&mut notices, 4, &mut pane, "held".into());
    let shown = pane.term.version();
    assert!(crate::native::shown(&pane.term).text.starts_with("Herdr disconnected: held"));
    disconnected(&mut notices, 4, &mut pane, "held".into());
    assert_eq!(pane.term.version(), shown, "the same notice again: unchanged");
    disconnected(&mut notices, 4, &mut pane, "gone".into());
    assert_ne!(pane.term.version(), shown, "another reason is shown");
    let _ = pane.term.feed(b"frame");
    let drawn = pane.term.version();
    disconnected(&mut notices, 4, &mut pane, "gone".into());
    assert_ne!(pane.term.version(), drawn, "a screen drawn since shows the notice again");
}

/// A viewed pane keeps herdr's controller while a client views the helper; unviewed it lets it go, unless input waits.
#[test]
fn an_unattended_helper_lets_go_of_herdrs_controller_unless_input_waits() {
    let mut pane = Pane::showing(term::Term::new(term::Config { cols: 10, rows: 2, ..Default::default() }));
    pane.leases = 1;
    assert!(demands(&pane, true), "viewed while a client views the helper");
    assert!(!demands(&pane, false), "nobody views the helper: let go");
    pane.queue.extend(b"x");
    assert!(demands(&pane, false), "typed input still goes out");
}

/// Herdr's control ending (native.rs closes it on a step error: "the helper goes on") does not hold the mux catalog: a
/// controller closed while its availability query is still out is catalog-ready. In a recording of
/// SSHSpaceTests testConnectingSpinnerPrecedesAuthenticationAndClearsOnFailure the query failed ("Herdr control ended:
/// availability: No such process"), the catalog never went out and the app opened no pane (:106, no prompt in 5 s).
#[test]
fn an_ended_herdr_does_not_hold_the_catalog() {
    if isolation::isolated() { return; }
    let tape=Tape::default();
    let mut herdr=Controller::new(crate::native::Startup::new(tape.clone()),PathBuf::new(),tape,PathBuf::new());
    herdr.availability.start(0).unwrap();
    assert!(!herdr.catalog_ready(),"fixture: the availability query is still out");
    herdr.close().unwrap();
    let ready=herdr.catalog_ready();
    for _ in 0..1000 { if herdr.availability.finished(){break} herdr.availability.step(0).unwrap(); std::thread::sleep(std::time::Duration::from_millis(5)); }
    assert!(ready,"a Herdr whose control ended must not hold the catalog");
}

/// HerdrChat:256: shutdown arrives, then mux's terminal sample is empty.
/// A retained native pane must stop advertising its cached Codex process even
/// though the physical scanner has no tty left on which to call unobserve.
#[test]
fn a_lost_server_invalidates_retained_panes_agent_discovery_without_a_tty() {
    let tape=Tape::default();
    let mut native=Native::new(false,&tape).unwrap();
    let config=Config::new("/herdr".into(),"/".into(),BTreeMap::new(),std::path::Path::new("/home"),None).unwrap();
    let endpoint=Endpoint{path:config.socket.clone(),device:1,inode:2,server:Default::default(),parent:None};
    let backend=native.model.backend("herdr:1:2",mux::Backend{kind:"herdr".into(),..Default::default()});
    let mut source=Source::new(1,backend,config.clone(),endpoint,tape.clone(),&mut native.model,0);
    source.adapter_mut().receive(&mut native.model,mux::Channel::Control,br#"{"id":"1","result":{"type":"session_snapshot","snapshot":{"panes":[{"pane_id":"p1","terminal_id":"term1","cols":80,"rows":24}],"tabs":[],"workspaces":[]}}}"#,&mut Vec::new()).unwrap();
    let id=source.adapter().id("term1").unwrap();
    let mut pane=Pane::external(String::new(),80,24);
    pane.identity=Some(api::SshProcess{pid:4242,executable:"/bin/zsh".into(),seconds:1,microseconds:0});
    pane.programs_observed(vec![api::MuxProgram{pid:4243,name:"codex".into(),..Default::default()}]);
    native.panes.insert(id,pane);
    let before=crate::process::discovery::panes(&native,|p|p.name=="codex");
    source.frame(id,br#"{"type":"terminal.closed","reason":"server is shutting down"}"#,&mut native.model).unwrap();
    let mut herdr=Controller::new(native.startup.clone(),PathBuf::new(),tape,PathBuf::new());
    herdr.bindings.insert(1,Binding{creator:None,origins:Default::default(),sample:0,rounds:0,backend,config,key:None,source,controls:Default::default(),retry:Default::default()});
    herdr.step(1,&mut native).unwrap();
    let after=crate::process::discovery::panes(&native,|p|p.name=="codex");
    assert_ne!(after,before,"Lost source left the discovery query unchanged, so the cached chat never gets an ending scan");
    assert!(native.panes[&id].pid().is_none()&&native.panes[&id].programs.is_empty(),"Lost source retains history, not agent authority");
    assert!(native.model.node(id).is_some(),"The terminal and readable history stay retained");
}

/// The fresh 081554 :256 capture completes discovery after shutdown, but its
/// Codex identities still live. Server authority, not OS death, ends this listing.
#[test]
fn a_stopped_herdr_ends_its_chat_listing_even_while_the_agent_process_lives() {
    use crate::parts::Part;
    use messages::api::{Call,commands};
    let helper=crate::parts::helper::Helper::fixture(false);
    let mut chat=crate::parts::chat::Chat::new(helper.clone());
    let process=crate::process::identity(std::process::id()).unwrap();
    let owner=helper.native();let mut native=owner.borrow_mut();
    let config=Config::new("/herdr".into(),"/".into(),BTreeMap::new(),std::path::Path::new("/home"),None).unwrap();
    let endpoint=Endpoint{path:config.socket.clone(),device:1,inode:2,server:Default::default(),parent:None};
    let backend=native.model.backend("herdr:1:2",mux::Backend{kind:"herdr".into(),..Default::default()});
    let source=Source::new(1,backend,config.clone(),endpoint,helper.tape(),&mut native.model,0);
    let id=native.model.create("retained-terminal",mux::Body::Pane(Default::default()));
    let window=native.model.create("window",mux::Body::Window(mux::Window{layout:Some(mux::Layout{x:0,y:0,cols:80,rows:24,cell:mux::Cell::Pane(id)}),..Default::default()}));
    let session=native.model.create("session",mux::Body::Session(mux::Session{windows:vec![window],..Default::default()}));
    native.model.edit(backend,|b:&mut mux::Backend|b.sessions=vec![session]);
    native.panes.insert(id,Pane::external(String::new(),80,24));
    let mut herdr=Controller::new(native.startup.clone(),PathBuf::new(),helper.tape(),PathBuf::new());
    herdr.bindings.insert(1,Binding{creator:None,origins:Default::default(),sample:0,rounds:0,backend,config,key:None,source,controls:Default::default(),retry:Default::default()});
    assert_eq!(herdr.backend(id,&native.model),Some(backend));
    native.herdr=Some(herdr);drop(native);
    let bound=crate::chat::Binding{chat:1,terminal:id,process:process.clone(),session:None,transcript:None,directory:"/".into()};
    let backend=helper.chat();
    backend.borrow_mut().receive(crate::chat::Event::Bound{binding:bound,value:api::ChatValue{key:"codex".into(),process:Some(api::ChatProcess{pid:process.pid,start:vec![process.seconds,process.microseconds],executable:process.executable.clone()}),..Default::default()}});
    backend.borrow_mut().receive(crate::chat::Event::Records{chat:1,items:vec![chat::Item{record:api::ChatRecord{id:"reply".into(),kind:api::ChatKind::ASSISTANT,text:"retained reply".into(),..Default::default()},..Default::default()}],historical:false,earlier:false,reset:false});
    backend.borrow_mut().listed();
    let mut out=crate::surface::Out::default();
    chat.call(1,commands::ChatOpen::ID,&api::ChatOpenParams{object:1,key:api::ChatKey::Chat(api::ChatKeyChat{chat:1})}.encoded(),0,&mut out);
    chat.step(0,&[],&mut out).unwrap();
    let listing=|out:&crate::surface::Out|out.envelopes.iter().filter_map(|e|match e{api::Envelope::Notify(n)=>match api::Notify::read(n.part,n.notify,&n.data){Some(api::Notify::Chat(api::notify::Chat::Listing(s)))=>Some(s.listing.is_some()),_=>None},_=>None}).last();
    assert_eq!(listing(&out),Some(true),"a live server still has a chat even without a foreground sample");
    out.envelopes.clear();
    {let mut native=owner.borrow_mut();let mut herdr=native.herdr.take().unwrap();herdr.bindings.get_mut(&1).unwrap().source.frame(id,br#"{"type":"terminal.closed","reason":"server is shutting down"}"#,&mut native.model).unwrap();native.herdr=Some(herdr);}
    chat.step(1,&[],&mut out).unwrap();
    let ended=listing(&out);
    let retained=owner.borrow().model.node(id).is_some();
    out.envelopes.clear();
    chat.call(2,commands::ChatOpen::ID,&api::ChatOpenParams{object:2,key:api::ChatKey::Open(api::ChatKeyOpen{chat:1})}.encoded(),1,&mut out);
    chat.step(1,&[],&mut out).unwrap();
    let history=out.envelopes.iter().any(|e|match e {api::Envelope::Notify(n)=>matches!(api::Notify::read(n.part,n.notify,&n.data),Some(api::Notify::Chat(api::notify::Chat::Records(s))) if s.records.as_ref().is_some_and(|r|r.records.iter().any(|r|r.text=="retained reply"))),_=>false});
    // Stop and join the fixture's asynchronous owners before any failing verdict.
    let mut closed=false;
    for _ in 0..1000 {if chat.close(crate::parts::Close::End,2,&mut out).unwrap(){closed=true;break}std::thread::yield_now();}
    assert!(closed,"the fixture's owners must join");
    assert!(history,"withdrawal retains readable conversation records");
    assert_eq!(crate::process::identity(process.pid).unwrap(),process,"the agent's OS identity still lives");
    assert!(retained,"server loss keeps the terminal and history");
    assert_eq!(ended,Some(false),"a stopped server must withdraw the live listing, not keep the app active until OS death");
}
