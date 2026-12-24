use super::*;
use crate::process::Snapshot;

fn process(pid:u32,parent:u32,uid:u32)->Snapshot{
    Snapshot{process:api::SshProcess{pid,..Default::default()},tty:0,group:0,foreground:0,parent,uid}
}

/// A hook's chain is its own account's processes up to the first one of another account (a Linux host's sshd), which
/// the snapshot refuses: that refusal ends the chain, as reaching init does. Only the asking process must be readable.
#[test]
fn a_chain_ends_at_the_first_process_of_another_account(){
    let (me,other)=(crate::process::uid(),crate::process::uid()+1);
    let table=[process(40,30,me),process(30,20,me),process(20,10,other),process(10,1,other)];
    let snapshot=|pid:u32|{let found=table.iter().find(|p|p.process.pid==pid).cloned().ok_or(io::ErrorKind::NotFound)?;
        if found.uid!=me{return Err(io::ErrorKind::PermissionDenied.into())}Ok(found)};
    assert_eq!(chain(40,snapshot).map(|c|c.into_keys().collect::<Vec<_>>()).map_err(|e|e.kind()),Ok(vec![30,40]));
    assert_eq!(chain(20,snapshot).map(|c|c.into_keys().collect::<Vec<_>>()).map_err(|e|e.kind()),Err(io::ErrorKind::PermissionDenied));
    let own=[process(40,30,me),process(30,1,me)];
    let snapshot=|pid:u32|own.iter().find(|p|p.process.pid==pid).cloned().ok_or(io::Error::from(io::ErrorKind::NotFound));
    assert_eq!(chain(40,snapshot).map(|c|c.into_keys().collect::<Vec<_>>()).map_err(|e|e.kind()),Ok(vec![30,40]));
}

/// A multiplexer receives the physical hook authority in its JSON environment. Its recording must keep the raw
/// reservation input too: replaying a public equality token changes both that environment's capability and socket.
#[cfg(feature="capture")]
#[test]
fn a_shared_hook_environment_replays_its_actual_reserved_authority() {
    let environment = |tape: crate::tape::Tape| {
        let root = crate::native::Startup::new(tape.clone());
        let mut hub = Hub::new(root.clone());
        hub.taped(tape);
        let environment = hub.shared().expect("shared endpoint");
        assert_eq!(hub.shared().expect("same shared endpoint"), environment);
        hub.clear();
        root.close().unwrap();
        environment
    };
    let tape = crate::tape::Tape::record();
    let recorded = environment(tape.clone());
    let rows = tape.take().into_iter().map(|row|(0,row)).collect();
    let replay = crate::tape::Tape::replay(rows);
    let actual = environment(replay.clone());
    assert_eq!(actual, recorded, "an exact Herdr send must use the same reserved authority, not its observation token");
    replay.finish().unwrap();
}

/// A hook endpoint below a deep root (a long HOME; a test root under macOS's /private/tmp) past sun_path's 104 bytes
/// still binds in its own directory and is reached, as Linux's descriptor path allows (macOS: through a link folder
/// under /tmp, removed once bound or connected, also when the connect fails).
#[test]
fn a_hook_endpoint_past_sun_path_binds_and_is_reached() {
    use std::os::unix::fs::PermissionsExt;
    let links=||std::fs::read_dir("/tmp").unwrap().filter_map(Result::ok).map(|entry|entry.file_name()).filter(|name|name.to_string_lossy().starts_with("dispatch-socket-")).collect::<std::collections::BTreeSet<_>>();
    let before=links();
    let root=std::env::temp_dir().join(format!("deep-{}-{}",std::process::id(),"d".repeat(100)));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root,std::fs::Permissions::from_mode(0o700)).unwrap();
    let path=root.join("h0123456789abcdef0123456789abcdef");
    assert!(path.as_os_str().len()>=104,"{}",path.display());
    let listener=crate::surface::listen(&path).unwrap();
    assert!(std::fs::symlink_metadata(&path).unwrap().file_type().is_socket(),"the socket is in its own directory");
    let server=std::thread::spawn(move||{
        let (mut socket,_)=listener.accept().unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut buffer=Vec::new();let mut chunk=[0;4096];
        let call=loop {
            let count=socket.read(&mut chunk).unwrap();assert!(count>0);buffer.extend_from_slice(&chunk[..count]);
            if let Some(Envelope::Call(call))=crate::surface::envelopes(&mut buffer).unwrap().into_iter().next(){break call}
        };
        let outcome=Outcome::Ok(api::ChatSetup::default().encoded());
        let mut bytes=Vec::new();messages::wire::sized(&mut bytes,|out|Envelope::Result(api::EnvelopeResult{route:0,call:call.call,outcome}).write(out));
        socket.write_all(&bytes).unwrap();
    });
    let call=||EnvelopeCall{route:0,call:1,part:commands::ChatSetup::PART,command:commands::ChatSetup::ID,params:api::ChatSetupParams{harness:"codex".into(),..Default::default()}.encoded()};
    assert!(matches!(exchange(&path,call(),Duration::from_secs(5)),Ok(Outcome::Ok(_))));
    server.join().unwrap();
    assert_eq!(exchange(&root.join("h00000000000000000000000000000000"),call(),Duration::from_secs(5)).err().map(|error|error.kind()),Some(io::ErrorKind::NotFound));
    assert_eq!(links(),before,"no link folder is left in /tmp");
    std::fs::remove_dir_all(root).unwrap();
}

/// 019 sender explicit endpoint: a read goes to its requester and uses that route's authority,
/// never the capability inherited by the terminal from a different helper.
#[test]
fn an_explicit_hook_route_uses_its_own_authority() {
    use std::os::unix::fs::PermissionsExt;
    let root=std::env::temp_dir().join(format!("hex-{}",std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root,std::fs::Permissions::from_mode(0o700)).unwrap();
    let path=root.join("h0123456789abcdef0123456789abcdef");
    let (_directory,address)=crate::surface::socket(&path).unwrap();
    let listener=UnixListener::bind(address).unwrap();
    let server=std::thread::spawn(move||{
        let (mut socket,_)=listener.accept().unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut buffer=Vec::new();let mut chunk=[0;4096];
        let call=loop {
            let count=socket.read(&mut chunk).unwrap();assert!(count>0);buffer.extend_from_slice(&chunk[..count]);
            if let Some(Envelope::Call(call))=crate::surface::envelopes(&mut buffer).unwrap().into_iter().next(){break call}
        };
        let api::Command::Chat(api::command::Chat::Ingest(params))=api::Command::read(call.part,call.command,&call.params).unwrap() else{panic!("not ingest")};
        assert_eq!(params.capability,vec![0x01,0x23,0x45,0x67,0x89,0xab,0xcd,0xef,0x01,0x23,0x45,0x67,0x89,0xab,0xcd,0xef]);
        let outcome=Outcome::Ok(api::ChatIngested{answers:None}.encoded());
        let mut bytes=Vec::new();messages::wire::sized(&mut bytes,|out|Envelope::Result(api::EnvelopeResult{route:0,call:call.call,outcome}).write(out));
        socket.write_all(&bytes).unwrap();
    });
    let params=api::ChatIngestParams{source:crate::process::identity(std::process::id()).unwrap(),capability:vec![255;16],harness:"claude".into(),..Default::default()};
    assert!(matches!(forward(Some(&path),true,params,Duration::from_secs(5)).unwrap(),Outcome::Ok(_)));
    server.join().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

/// An answer larger than a hook connection carries is that hook's error, told in its place: the hook is answered and the
/// caller's step goes on (it was an error that ended the helper).
#[test]
fn an_answer_too_large_for_a_hook_is_its_error() {
    let mut hub=Hub::new(crate::native::Startup::new(Default::default()));
    let (near,_far)=UnixStream::pair().unwrap();
    let socket=Resource::open(Default::default(),"native/hooks/peer/1/resource".into(),Some(near)).unwrap();
    hub.peers.insert(1,Peer{endpoint:0,capability:Vec::new(),grant:None,socket,pane:0,source:Default::default(),owner:Default::default(),
        buffer:Vec::new(),output:VecDeque::new(),call:Some(9),command:None,replying:false,deadline:Instant::now()});
    hub.reply(1,Outcome::Error("x".repeat(LIMIT))).unwrap();
    let peer=&hub.peers[&1];
    assert!(peer.call.is_none()&&peer.replying);
    let mut bytes=peer.output.iter().copied().collect::<Vec<_>>();
    let answer=crate::surface::envelopes(&mut bytes).unwrap();
    assert!(matches!(&answer[..],[Envelope::Result(EnvelopeResult{call:9,outcome:Outcome::Error(why),..})] if why.starts_with("too_large")),"{answer:?}");
}

/// A grant whose hook endpoint cannot be made now (descriptors exhausted) has no hooks until a later publish makes it;
/// the publish goes on (it was an error that ended the helper).
#[test]
fn a_hook_endpoint_that_cannot_be_made_is_made_later() {
    if isolation::isolated(){return}
    let mut hub=Hub::new(crate::native::Startup::new(Default::default()));
    let binding=crate::chat::Binding{chat:1,terminal:3,process:crate::process::identity(std::process::id()).unwrap(),session:Some("11111111-1111-4111-8111-111111111111".into()),transcript:None,directory:"/".into()};
    let grant=||Grant{harness:"claude".into(),binding:binding.clone(),sources:vec![binding.process.clone()]};
    RESERVE_REFUSED.set(true);
    let refused=hub.publish(vec![grant()]);
    RESERVE_REFUSED.set(false);
    refused.expect("a refused endpoint is not the helper's end");assert!(hub.leases.is_empty());
    hub.publish(vec![grant()]).unwrap();assert_eq!(hub.leases.len(),1,"a later publish makes it");
    hub.clear();
}
