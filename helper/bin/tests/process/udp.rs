//! Server retention expires from authenticated activity, using the protocol clock without waiting.
use dispatch_helper::{surface::Link,udp::{self,key::Key,way::Way}};
use messages::api::{Envelope,EnvelopeCancel};
use std::{io,net::UdpSocket};

#[test]
fn disconnected_udp_sessions_expire_after_authenticated_idle() -> io::Result<()> {
    let idle=24*60*60*1000;
    let socket=UdpSocket::bind("127.0.0.1:0")?;
    let address=socket.local_addr()?;
    let way=|role,epoch|Way::udp(Key([7;16]),role,udp::conn::CONFIG,epoch).map_err(|_|io::Error::other("AES unavailable"));
    let mut server=udp::Stream::server(socket,way(ssp::transport::Role::Server,None)?)?;
    let mut viewer=udp::Stream::viewer(UdpSocket::bind("127.0.0.1:0")?,address,way(ssp::transport::Role::Client,Some(1))?)?;
    // A datagram sent is read once it arrived: Darwin's loopback delivers it a moment after the send returns (Linux's
    // before), and a read before then finds nothing.
    let arrived=|server:&udp::Stream|{
        let fds:Vec<_>=server.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect();
        assert!(dispatch_helper::io::wait_on(&fds,Some(5000)).iter().any(|(readable,_)|*readable),"the datagram arrived");
    };
    // A fresh authenticated datagram just before expiry keeps the same session alive.
    let last=idle+9;
    for (now,call) in [(10,1),(last,2)] {
        let message=Envelope::Cancel(EnvelopeCancel{route:0,call});
        viewer.send(now,vec![message.clone()])?;
        arrived(&server);
        assert_eq!((server.receive(now,&[(true,false)])?,server.heard()),(Some(vec![message]),Some(now)));
    }
    // Unauthenticated traffic never extends that window.
    UdpSocket::bind("127.0.0.1:0")?.send_to(b"invalid",address)?;
    arrived(&server);
    let before=server.receive(last+idle-1,&[(true,false)])?;
    let after=server.receive(last+idle,&[(false,false)])?;
    assert_eq!((server.heard(),before,after),(Some(last),Some(Vec::new()),None));
    Ok(())
}

/// Lifecycle notifications keep their Commands priority and use reliable delivery after packet loss.
#[test]
fn command_notifications_reach_the_peer_after_loss() -> io::Result<()> {
    use messages::api::{self, EnvelopeNotify};
    let way=|role,epoch|Way::udp(Key([7;16]),role,udp::conn::CONFIG,epoch).map_err(|_|io::Error::other("AES unavailable"));
    let mut viewer=udp::Lanes::new(way(ssp::transport::Role::Client,Some(1))?,true);
    let mut server=udp::Lanes::new(way(ssp::transport::Role::Server,None)?,false);
    for datagram in viewer.datagrams(0)? { server.open(0,&datagram)?; }
    for datagram in server.datagrams(30)? { viewer.open(30,&datagram)?; }
    let notify=api::Notify::Ssh(api::notify::Ssh::Ended(api::SshEnded{route:7,why:"the host ended".into(),..Default::default()}));
    let (part,id)=notify.id();
    let ended=Envelope::Notify(EnvelopeNotify{route:0,part,notify:id,data:notify.encoded()});
    assert_eq!(dispatch_helper::surface::Class::of(&ended),dispatch_helper::surface::Class::Commands);
    server.push(ended.clone());
    // Discard the first transmission, then exchange actual authenticated datagrams until retransmission settles.
    let _lost=server.datagrams(100)?;
    let (mut at_viewer,mut at_server)=(Vec::new(),Vec::new());
    for now in (150..10_000).step_by(50) {
        for datagram in viewer.datagrams(now)? { at_server.extend(server.open(now,&datagram)?.0); }
        for datagram in server.datagrams(now+10)? { at_viewer.extend(viewer.open(now+10,&datagram)?.0); }
    }
    assert_eq!((at_viewer,at_server),(vec![ended],vec![]));
    Ok(())
}

/// A mutation's earlier semantic state precedes its result; keys and unrelated bulk keep their priorities.
#[test]
fn mutation_results_wait_for_prior_semantic_notifications() {
    use dispatch_helper::surface::{Class,Queue};
    use messages::api::{self,Call,EnvelopeCall,EnvelopeNotify,EnvelopeResult,Outcome};
    for part in [api::commands::FilesOpen::PART,api::commands::PtyOpen::PART] {
        let bulk=Envelope::Notify(EnvelopeNotify{route:1,part,notify:0,data:vec![1,2,3]});
        let state=|version|{
            let notify=api::Notify::Mux(api::notify::Mux::Tree(api::MuxTreeState{object:10,version,tree:api::MuxTree::default()}));
            let (part,id)=notify.id();Envelope::Notify(EnvelopeNotify{route:1,part,notify:id,data:notify.encoded()})
        };
        let tree=state(10);
        let created=Envelope::Result(EnvelopeResult{route:1,call:62,outcome:Outcome::Ok(api::MuxCreated{node:11,pane:9}.encoded())});
        let key=Envelope::Call(EnvelopeCall{route:1,call:63,part:api::commands::PtyKey::PART,command:api::commands::PtyKey::ID,params:api::PtyKeyParams::default().encoded()});
        let later=state(11);
        let mut queue=Queue::default();
        for envelope in [bulk.clone(),tree.clone(),created.clone(),key.clone(),later.clone()] {queue.push(envelope);}
        let got:Vec<_>=std::iter::from_fn(||queue.pop(Class::Keys,Class::Files)).collect();
        // The newer tree takes the waiting one's place and sequence (last-wins, spec "Mosh"): the result still follows a
        // tree showing what it did, now the newest (coordinator decision 81ec4aa2).
        let expected=if part==api::commands::PtyOpen::PART {vec![key,bulk,later,created]} else {vec![key,later,created,bulk]};
        assert_eq!(got,expected);
    }
}

/// A refused synchronization acknowledgement ends that call, not the still-open view subscription.
#[test]
fn recovery_refusal_keeps_the_open_view_for_later_pushed_state(){
 use dispatch_helper::parts::pty::Receiver;
 use messages::api::{self,Call,EnvelopeCall,EnvelopeNotify,EnvelopeResult,Outcome};
 fn notify(value:api::Notify)->Envelope{let(part,id)=value.id();Envelope::Notify(EnvelopeNotify{route:1,part,notify:id,data:value.encoded()})}

 let key=api::PtyOpenParams{object:7,pane:6,grid:None,above:None};
 let mut receiver=Receiver::default();
 receiver.relay(Envelope::Call(EnvelopeCall{route:1,call:1,part:api::commands::PtyOpen::PART,command:api::commands::PtyOpen::ID,params:key.encoded()}),0);
 let mut state=state::State::default();
 let mut observed=Vec::new();
 for (version,text) in [(1,b"before".to_vec()),(2,b"after".to_vec())]{
  let update=api::PtyUpdate{object:7,version,state:Some(api::PtyState{cols:6,rows:1,lines:vec![api::PtyLine{cols:6,text,..Default::default()}],..Default::default()}),..Default::default()};
  let value=api::PtyValue{key:key.clone(),update:update.clone(),history:None};
  let mut got=Vec::new();
  for piece in state.send(7,&value.encoded(),state::Recovery::Replace){
   let value=match piece{state::Notify::Root(v)=>api::notify::Pty::Root(v),state::Notify::Chunk(v)=>api::notify::Pty::Chunk(v),state::Notify::Hashes(v)=>api::notify::Pty::Hashes(v),state::Notify::Gone(v)=>api::notify::Pty::Gone(v)};
   got.extend(receiver.heard(1,notify(api::Notify::Pty(value)),version));
  }
  observed.push(got);
  if version==1 {
   let mut calls=Vec::new();receiver.recover(1,|route,command,params|{calls.push((route,command,params));67});assert_eq!(calls.len(),1);
   assert!(receiver.heard(1,Envelope::Result(EnvelopeResult{route:1,call:67,outcome:Outcome::Error("permission_denied: This SSH feature is disabled".into())}),1).is_empty());
  }
 }
 let make=|version,text:Vec<u8>|vec![notify(api::Notify::Pty(api::notify::Pty::State(api::PtyUpdate{object:7,version,state:Some(api::PtyState{cols:6,rows:1,lines:vec![api::PtyLine{cols:6,text,..Default::default()}],..Default::default()}),..Default::default()})))];
 assert_eq!(observed,vec![make(1,b"before".to_vec()),make(2,b"after".to_vec())]);

}

/// Spec "Server over server": the session outlives its viewer. A viewer coming back with the same key (udp.open's
/// fresh epoch) finds what it opened as it left it, its version going on: a reconnect is not a new server.
#[test]
fn a_reconnecting_viewer_finds_its_objects_as_it_left_them() -> io::Result<()> {
    use messages::api::{self,Call as _,EnvelopeCall,Notify,commands,notify};
    let mut app=super::App::new();
    let open=|app:&mut super::App,call|{app.call(call,commands::UdpOpen::PART,commands::UdpOpen::ID,api::UdpOpenParams{client:Some("reconnect".into()), ..Default::default() }.encoded());
        commands::UdpOpen::read_result(&app.result(call)).unwrap()};
    let start=std::time::Instant::now();
    // A viewer that says bye however the test ends: a session a viewer reached ends only so (or after IDLE).
    struct Bye(udp::Stream);
    impl Drop for Bye { fn drop(&mut self) { self.0.end(0) } }
    // A viewer of the server's session at that epoch: what it sends, then the mux notification of object 1 it waits for.
    let view=|server:&api::UdpServer,send:Vec<Envelope>|->io::Result<(Bye,Notify)>{
        let way=Way::udp(Key(server.key.clone().try_into().unwrap()),ssp::transport::Role::Client,udp::conn::VIEWER,server.epoch).map_err(|_|io::Error::other("AES unavailable"))?;
        let mut viewer=Bye(udp::Stream::viewer(UdpSocket::bind("127.0.0.1:0")?,([127,0,0,1],server.port).into(),way)?);
        viewer.0.send(start.elapsed().as_millis() as u64,send)?;
        for _ in 0.. {
            assert!(start.elapsed().as_secs()<30,"no mux notification of object 1");
            let fds:Vec<_>=viewer.0.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect();
            let now=start.elapsed().as_millis() as u64;
            let ready=dispatch_helper::io::wait_on(&fds,Some(viewer.0.deadline(now).map_or(100,|d|d.saturating_sub(now).min(100))));
            let now=start.elapsed().as_millis() as u64;
            for e in viewer.0.receive(now,&ready)?.expect("the session goes on") {
                if let Envelope::Notify(n)=e && let Some(Notify::Mux(m))=Notify::read(n.part,n.notify,&n.data)
                    && matches!(&m,notify::Mux::Root(api::StateRoot{object:1,..})|notify::Mux::Gone(api::StateGone{object:1,..})) { return Ok((viewer,Notify::Mux(m))) }
            }
            viewer.0.send(now,Vec::new())?;
        }
        unreachable!()
    };
    let call=|call,command:api::Command|{let (part,id)=command.id();Envelope::Call(EnvelopeCall{route:0,call,part,command:id,params:command.encoded()})};
    let first=open(&mut app,1);
    // As a login grants its host (without SHELL_LIFECYCLE the host withholds its mux values).
    let grant=call(1,api::Command::Permission(api::command::Permission::Set(api::PermissionGrant{capabilities:vec![api::permission_capability_names::SHELL_LIFECYCLE.into()]})));
    let (_left,opened)=view(&first,vec![grant,call(2,api::Command::Mux(api::command::Mux::Open(api::MuxOpenParams{features:None,object:1,key:api::MuxKey::Backends})))])?;
    let again=open(&mut app,2);
    assert_eq!((again.port,&again.key,again.epoch>first.epoch),(first.port,&first.key,true));
    // A reconnect is an authorized restart: the server forgets the grant its last viewer set (permission.rs
    // `restarted`), so the viewer coming back grants it again first, as every client does after a takeover.
    let regrant=call(1,api::Command::Permission(api::command::Permission::Set(api::PermissionGrant{capabilities:vec![api::permission_capability_names::SHELL_LIFECYCLE.into()]})));
    let (_viewer,back)=view(&again,vec![regrant,call(2,api::Command::Mux(api::command::Mux::Have(api::StateHaveParams{object:1,..Default::default()})))])?;
    // The object it opened, not gone (a new server would have none): as it left it, or (the host's world changed
    // meanwhile, as a multiplexer's availability check ending) newer, its version going on.
    let root=|n:&Notify|match n{Notify::Mux(notify::Mux::Root(r))=>Some(r.clone()),_=>None};
    let (left,found)=(root(&opened).expect("the opened object's root"),root(&back).expect("the object is still open"));
    assert!(found==left||found.version>left.version,"{found:?} after {left:?}");
    app.end();
    Ok(())
}

/// Spec "Server over server" (MOSH_SERVER_NETWORK_TMOUT, the app's setting its local passes in udp.open): a session whose
/// viewer went away without bye ends once that long passed without authenticated traffic, not after 24 h. Its client
/// opening again then gets a new server (a new key), not the old session.
#[test]
fn a_session_ends_after_the_network_timeout_udp_open_gave() -> io::Result<()> {
    use messages::api::{self,Call as _,EnvelopeCall,commands};
    let mut app=super::App::new();
    let open=|app:&mut super::App,call|{app.call(call,commands::UdpOpen::PART,commands::UdpOpen::ID,api::UdpOpenParams{client:Some("timeout".into()),network_timeout:Some(1)}.encoded());
        commands::UdpOpen::read_result(&app.result(call)).unwrap()};
    let first=open(&mut app,1);
    let start=std::time::Instant::now();
    let way=Way::udp(Key(first.key.clone().try_into().unwrap()),ssp::transport::Role::Client,udp::conn::VIEWER,first.epoch).map_err(|_|io::Error::other("AES unavailable"))?;
    let mut viewer=udp::Stream::viewer(UdpSocket::bind("127.0.0.1:0")?,([127,0,0,1],first.port).into(),way)?;
    // The server heard its viewer: it answers (the call's result).
    let command=api::Command::Mux(api::command::Mux::Open(api::MuxOpenParams{features:None,object:1,key:api::MuxKey::Backends}));
    let (part,id)=command.id();
    viewer.send(0,vec![Envelope::Call(EnvelopeCall{route:0,call:1,part,command:id,params:command.encoded()})])?;
    loop {
        assert!(start.elapsed().as_secs()<30,"the server never answered its viewer");
        let fds:Vec<_>=viewer.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect();
        let now=start.elapsed().as_millis() as u64;
        let ready=dispatch_helper::io::wait_on(&fds,Some(viewer.deadline(now).map_or(100,|d|d.saturating_sub(now).min(100))));
        let now=start.elapsed().as_millis() as u64;
        if viewer.receive(now,&ready)?.expect("the session goes on").iter().any(|e|matches!(e,Envelope::Result(_))) { break }
        viewer.send(now,Vec::new())?;
    }
    // The viewer goes without bye; its client comes back past the timeout to a new server.
    drop(viewer);
    let mut call=2;
    let again=loop {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let again=open(&mut app,call);call+=1;
        if again.key!=first.key { break again }
        assert!(start.elapsed().as_secs()<15,"the session outlived its 1 s network timeout");
    };
    // Its client disconnects from the new server: it ends now, not at its unheard timeout (no leftover server).
    let way=Way::udp(Key(again.key.clone().try_into().unwrap()),ssp::transport::Role::Client,udp::conn::VIEWER,again.epoch).map_err(|_|io::Error::other("AES unavailable"))?;
    udp::Stream::viewer(UdpSocket::bind("127.0.0.1:0")?,([127,0,0,1],again.port).into(),way)?.end(start.elapsed().as_millis() as u64);
    app.end();
    Ok(())
}

/// An open already queued at an expiring server still gets a fresh session, not a discovery socket error.
#[cfg(target_os = "linux")]
#[test]
fn a_queued_open_survives_udp_session_retirement() -> io::Result<()> {
    use dispatch_helper::{host,io::wait_on};
    use messages::api::{self,Call as _,commands};
    use std::{fs,os::unix::{fs::DirBuilderExt,net::UnixListener}};

    let mut app=super::App::new();
    let folder=app.root.join(".dispatch");
    fs::DirBuilder::new().mode(0o700).create(&folder)?;
    fs::write(folder.join("u0.owner"),b"retiring")?;
    let listener=UnixListener::bind(folder.join("u0"))?;
    let socket=UdpSocket::bind("127.0.0.1:0")?;
    let address=socket.local_addr()?;
    let key=Key([7;16]);
    let way=|role,epoch|Way::udp(key,role,udp::conn::CONFIG,epoch).map_err(|_|io::Error::other("AES unavailable"));
    let mut stream=udp::Stream::server(socket,way(ssp::transport::Role::Server,None)?)?;
    let mut viewer=udp::Stream::viewer(UdpSocket::bind("127.0.0.1:0")?,address,way(ssp::transport::Role::Client,Some(1))?)?;
    stream.network_timeout(Some(1));
    let mut old=host::Server::new(stream,Some(listener),address.port(),key,None)?;
    let ready=|server:&host::Server|{
        let fds:Vec<_>=server.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect();
        wait_on(&fds,Some(5000))
    };
    let message=Envelope::Cancel(EnvelopeCancel{route:0,call:1});
    viewer.send(0,vec![message.clone()])?;
    assert_eq!(old.receive(0,&ready(&old))?,Some(vec![message]));
    drop(viewer);

    let client=Some("retiring".into());
    app.call(1,commands::UdpOpen::PART,commands::UdpOpen::ID,api::UdpOpenParams{client:client.clone(),network_timeout:Some(1)}.encoded());
    let connected=ready(&old);
    assert!(connected[1].0,"the reopen connected to the old discovery listener");
    assert!(old.receive(999,&connected)?.is_some());
    let queued=ready(&old);
    assert!(queued[2].0,"the retiring server's accepted socket has an unread request");
    assert!(old.receive(1000,&queued)?.is_none(),"the old session expires at its authenticated idle deadline");
    drop(old);

    let fresh=commands::UdpOpen::read_result(&app.result(1)).expect("the queued open gets a new UDP offer");
    assert_ne!(fresh.key,key.0,"an expired session cannot be offered again");
    app.call(2,commands::UdpClose::PART,commands::UdpClose::ID,api::UdpCloseParams{port:fresh.port,epoch:fresh.epoch,client,key:Some(fresh.key)}.encoded());
    app.result(2);
    app.end();
    Ok(())
}

/// A recording UDP server ended by its viewer's bye keeps all it sent in its capture, its own bye too (said at its link's
/// end): a replay of that capture sends the bye again and must find it there (r55 Linux replay: 482 captures skipped,
/// 'capture has no resource fact link:send').
#[cfg(feature = "capture")]
#[test]
fn a_udp_servers_own_bye_is_in_its_capture() -> io::Result<()> {
    use messages::api::{self,Call as _,commands};
    let mut app=super::App::configured(false,|root,command|{command.env("DISPATCH_CAPTURE",root.join("captures/helper-%p.rpl.zst"));});
    app.call(1,commands::UdpOpen::PART,commands::UdpOpen::ID,api::UdpOpenParams{client:Some("bye".into()),..Default::default()}.encoded());
    let server=commands::UdpOpen::read_result(&app.result(1)).unwrap();
    let start=std::time::Instant::now();
    let way=Way::udp(Key(server.key.clone().try_into().unwrap()),ssp::transport::Role::Client,udp::conn::VIEWER,server.epoch).map_err(|_|io::Error::other("AES unavailable"))?;
    let mut viewer=udp::Stream::viewer(UdpSocket::bind("127.0.0.1:0")?,([127,0,0,1],server.port).into(),way)?;
    viewer.end(start.elapsed().as_millis() as u64);
    // The server's capture: written once it exited (its port free again).
    let captures=app.root.join("captures");
    let reactors=|| std::fs::read_dir(&captures).into_iter().flatten().flatten().map(|e|e.path())
        .filter(|p|p.file_name().unwrap().to_string_lossy().starts_with("reactor-")).collect::<Vec<_>>();
    let rows=loop {
        assert!(start.elapsed().as_secs()<30,"no finished UDP server capture in {captures:?}: {:?}",reactors());
        let found=reactors().into_iter().map(|path|{
            let out=std::process::Command::new(env!("CARGO_BIN_EXE_dispatch-helper")).args(["capture","inspect"]).arg(&path).args(["--limit","1000000"]).output().unwrap();
            String::from_utf8_lossy(&out.stdout).lines().map(|l|l.split_whitespace().skip(1).take(3).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>()
        }).find(|rows|rows.iter().any(|r|r=="record link send")&&rows.iter().any(|r|r=="close reactor"));
        if let Some(rows)=found { break rows }
        dispatch_helper::io::wait(&[],Some(50));
    };
    let last=|row:&str|rows.iter().rposition(|r|r.starts_with(row));
    assert!(last("record link send")>last("reactor pass"),"the server's bye (its link's last send, after its stop pass) is not in its capture: {:?}",&rows[rows.len().saturating_sub(12)..]);
    app.end();
    Ok(())
}

/// A network drop keeps a session and what it owns; an explicit
/// disconnect (the viewer's bye) ends what its session owns before the viewer's close returns (the server says its bye
/// after its cleanup), then the server exits at once, its UDP port free. Bounded polls only so that a hang fails.
#[test]
fn a_viewers_bye_returns_once_its_session_ended_what_it_owned() -> io::Result<()> {
    use messages::api::{self,Call as _,EnvelopeCall,Outcome,commands};
    unsafe extern "C" { fn kill(pid:i32,signal:i32)->i32; }
    let alive=|pid:u32|unsafe{kill(pid as i32,0)}==0;
    let mut app=super::App::new();
    let open=|app:&mut super::App,call|{app.call(call,commands::UdpOpen::PART,commands::UdpOpen::ID,api::UdpOpenParams{client:Some("bye".into()),..Default::default()}.encoded());
        commands::UdpOpen::read_result(&app.result(call)).unwrap()};
    let server=open(&mut app,1);
    // The UDP server: the private helper's child serving udp.open.
    let helper=app.child.id();
    let process=if cfg!(target_os="linux") {
        let children=std::fs::read_dir(format!("/proc/{helper}/task"))?.flat_map(|t|std::fs::read_to_string(t.unwrap().path().join("children")).unwrap_or_default()
            .split_whitespace().map(|p|p.parse::<u32>().unwrap()).collect::<Vec<_>>()).collect::<Vec<_>>();
        *children.iter().find(|p|std::fs::read(format!("/proc/{p}/cmdline")).unwrap_or_default().split(|b|*b==0).any(|a|a==b"udp")).expect("the UDP server process")
    } else {
        // No /proc: the process table as ps(1) shows it, each process's parent and arguments.
        let table=std::process::Command::new("/bin/ps").args(["-axo","pid=,ppid=,args="]).output()?;
        String::from_utf8_lossy(&table.stdout).lines().find_map(|line|{
            let mut words=line.split_whitespace();let (pid,parent)=(words.next()?.parse::<u32>().ok()?,words.next()?.parse::<u32>().ok()?);
            (parent==helper&&words.skip(1).any(|word|word=="udp")).then_some(pid)
        }).expect("the UDP server process")
    };
    let start=std::time::Instant::now();
    let viewer=|server:&api::UdpServer|->io::Result<udp::Stream>{
        let way=Way::udp(Key(server.key.clone().try_into().unwrap()),ssp::transport::Role::Client,udp::conn::VIEWER,server.epoch).map_err(|_|io::Error::other("AES unavailable"))?;
        udp::Stream::viewer(UdpSocket::bind("127.0.0.1:0")?,([127,0,0,1],server.port).into(),way)
    };
    let ask=|viewer:&mut udp::Stream,call,command:api::Command|->io::Result<Vec<u8>>{
        let (part,id)=command.id();
        viewer.send(start.elapsed().as_millis() as u64,vec![Envelope::Call(EnvelopeCall{route:0,call,part,command:id,params:command.encoded()})])?;
        loop {
            assert!(start.elapsed().as_secs()<30,"the server never answered call {call}");
            let fds:Vec<_>=viewer.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect();
            let now=start.elapsed().as_millis() as u64;
            let ready=dispatch_helper::io::wait_on(&fds,Some(viewer.deadline(now).map_or(100,|d|d.saturating_sub(now).min(100))));
            let now=start.elapsed().as_millis() as u64;
            for e in viewer.receive(now,&ready)?.expect("the session goes on") {
                if let Envelope::Result(r)=e && r.call==call { let Outcome::Ok(bytes)=r.outcome else { panic!("call {call}: {:?}",r.outcome) }; return Ok(bytes) }
            }
            viewer.send(now,Vec::new())?;
        }
    };
    // As a login grants its host; then a pane the session owns, its program's pid.
    let mut dropped=viewer(&server)?;
    ask(&mut dropped,1,api::Command::Permission(api::command::Permission::Set(api::PermissionGrant{capabilities:vec![api::permission_capability_names::SHELL_LIFECYCLE.into()]})))?;
    let pane=commands::MuxCreate::read_result(&ask(&mut dropped,2,api::Command::Mux(api::command::Mux::Create(api::MuxCreateParams{parent:0,command:Some(super::script("exec sleep 1000")),..Default::default()})))?).unwrap().pane;
    let pid=commands::MuxProcess::read_result(&ask(&mut dropped,3,api::Command::Mux(api::command::Mux::Process(api::MuxProcessParams{pane})))?).unwrap().process.unwrap().pid;
    // A network drop (no bye): the same session, its pane's program still running.
    drop(dropped);
    let again=open(&mut app,2);
    assert_eq!((again.port,&again.key,alive(pid),alive(process)),(server.port,&server.key,true,true),"a dropped viewer's session ended");
    let mut back=viewer(&again)?;
    // Its new epoch is an authorized restart: the grant goes with the old one (permission.rs `restarted`), so the viewer
    // coming back grants it again before it calls, as every client does after a takeover.
    ask(&mut back,1,api::Command::Permission(api::command::Permission::Set(api::PermissionGrant{capabilities:vec![api::permission_capability_names::SHELL_LIFECYCLE.into()]})))?;
    ask(&mut back,2,api::Command::Mux(api::command::Mux::Process(api::MuxProcessParams{pane})))?;
    back.end(start.elapsed().as_millis() as u64);
    assert!(!alive(pid),"the viewer's close returned while its session's pane program {pid} still ran");
    let after=std::time::Instant::now();
    while alive(process)||UdpSocket::bind(("0.0.0.0",server.port)).is_err() {
        assert!(after.elapsed().as_secs()<5,"the UDP server {process} outlived its viewer's bye (port {} held: {})",server.port,UdpSocket::bind(("0.0.0.0",server.port)).is_err());
        dispatch_helper::io::wait(&[],Some(10));
    }
    app.end();
    Ok(())
}
