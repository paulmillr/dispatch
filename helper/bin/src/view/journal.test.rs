use super::*;
use messages::api::{Envelope,EnvelopeResult,Outcome};

#[test]
#[cfg(feature="capture")]
fn a_refused_capture_does_not_fail_the_frontends_io() {
    use std::{io::Read,os::fd::OwnedFd};
    let root=std::path::PathBuf::from(std::env::var_os("TMPDIR").unwrap()).join(format!("capture-observer-{}",std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path=root.join("front.rpl.zst");
    let mut writer=captures::Writer::new(File::create_new(&path).unwrap()).unwrap();
    for (stream,kind) in [("host",captures::Kind::FRAMES),("terminal",captures::Kind::BYTES)] {
        writer.push(&captures::Entry {stream:stream.into(),clock:0,error:None,event:captures::Event::Open(captures::Open{kind,name:vec![],pid:None})}).unwrap();
    }
    let mut journal=Journal::default();journal.writer=Some((writer,std::time::Instant::now()));
    let orphan=Envelope::Result(EnvelopeResult{route:0,call:crate::relay::OWN,outcome:Outcome::Ok(vec![1])});
    journal.frames("host",true,&[orphan]).unwrap();
    let (stream,mut peer)=std::os::unix::net::UnixStream::pair().unwrap();
    let mut output=File::from(OwnedFd::from(stream));let mut pending=b"the terminal keeps working".to_vec();
    journal.flush(&mut output,&mut pending).unwrap();drop(output);drop(journal);
    let mut actual=Vec::new();peer.read_to_end(&mut actual).unwrap();assert_eq!(actual,b"the terminal keeps working");assert!(pending.is_empty());
    let mut reader=captures::Reader::new(File::open(path).unwrap(),64<<20).unwrap();
    assert!(reader.next().unwrap().is_some());assert!(reader.next().unwrap().is_some());assert!(reader.next().is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg(feature="capture")]
fn relay_own_calls_and_results_are_in_the_frontend_capture() {
    use crate::{surface::Pipe,view::Client};
    use messages::api::{Call,EnvelopeCall,UdpOpenParams,UdpCloseParams,UdpServer,commands};
    use std::{io::{Read,Write},os::fd::OwnedFd,time::Instant};
    let root=std::path::PathBuf::from(std::env::var_os("TMPDIR").unwrap()).join(format!("capture-relay-{}",std::process::id()));
    std::fs::create_dir(&root).unwrap();let path=root.join("front.rpl.zst");
    let mut writer=captures::Writer::new(File::create_new(&path).unwrap()).unwrap();
    let opened=captures::Entry{stream:"host".into(),clock:0,event:captures::Event::Open(captures::Open{kind:captures::Kind::FRAMES,name:vec![],pid:None}),error:None};
    let terminal=captures::Entry{stream:"terminal".into(),clock:0,event:captures::Event::Open(captures::Open{kind:captures::Kind::BYTES,name:vec![],pid:None}),error:None};
    let link=captures::Entry{stream:"link".into(),clock:0,event:captures::Event::Open(captures::Open{kind:captures::Kind::FRAMES,name:vec![],pid:None}),error:None};
    writer.push(&opened).unwrap();writer.push(&terminal).unwrap();writer.push(&link).unwrap();
    let (stream,mut peer)=std::os::unix::net::UnixStream::pair().unwrap();
    let pipe=Pipe::new(File::from(OwnedFd::from(stream.try_clone().unwrap())),File::from(OwnedFd::from(stream)),None,false).unwrap();
    let mut client=Client {remote:crate::relay::Remote::Attached(pipe),start:Instant::now(),serial:1,pty:None,mux:None,journal:Journal{client:Some("viewer-fixture".into()),writer:Some((writer,Instant::now()))},owed: Default::default(), door:Default::default()};
    let mut trying=client.trying(0,None,Ok(std::net::Ipv4Addr::LOCALHOST.into())).unwrap().unwrap();
    let call=Envelope::Call(EnvelopeCall{route:0,call:crate::relay::OWN,part:commands::UdpOpen::PART,command:commands::UdpOpen::ID,params:UdpOpenParams{ client: Some("viewer-fixture".into()), ..Default::default() }.encoded()});
    let wire=|e:&Envelope|{let mut bytes=vec![];messages::wire::sized(&mut bytes,|out|e.write(out));bytes};
    let mut actual=vec![0;wire(&call).len()];peer.read_exact(&mut actual).unwrap();assert_eq!(actual,wire(&call));
    const KEY:&[u8]=b"capture-key-test";
    let server=UdpServer{port:7,key:KEY.to_vec(),..Default::default()};
    let reply=messages::api::EnvelopeResult{route:0,call:crate::relay::OWN,outcome:Outcome::Ok(server.encoded())};
    peer.write_all(&wire(&Envelope::Result(reply.clone()))).unwrap();
    let (got,_)=client.poll(&[],Some(0)).unwrap().unwrap();assert_eq!(got,vec![Envelope::Result(reply.clone())]);
    trying.answer(&reply,0);trying.end(&mut client.observed(),0).unwrap();
    let closing=Envelope::Call(EnvelopeCall{route:0,call:crate::relay::OWN,part:commands::UdpClose::PART,command:commands::UdpClose::ID,params:UdpCloseParams{port:7,client:Some("viewer-fixture".into()),key:Some(KEY.to_vec()),..Default::default()}.encoded()});
    let mut actual=vec![0;wire(&closing).len()];peer.read_exact(&mut actual).unwrap();assert_eq!(actual,wire(&closing));
    let done=Envelope::Result(messages::api::EnvelopeResult{route:0,call:crate::relay::OWN,outcome:Outcome::Ok(vec![])});
    peer.write_all(&wire(&done)).unwrap();assert_eq!(client.poll(&[],Some(0)).unwrap().unwrap().0,vec![done.clone()]);
    drop(client);drop(peer);
    let mut reader=captures::Reader::new(File::open(&path).unwrap(),64<<20).unwrap();let mut rows=Vec::new();let mut markers=Vec::new();
    for _ in 0.. {let Some(mut row)=reader.next().unwrap() else {break};row.clock=0;markers.push(reader.masked());rows.push(row);}
    let masked=Envelope::Result(messages::api::EnvelopeResult{outcome:Outcome::Ok(UdpServer{key:vec![],..server}.encoded()),..reply});
    let masked_close=Envelope::Call(EnvelopeCall{route:0,call:crate::relay::OWN,part:commands::UdpClose::PART,command:commands::UdpClose::ID,params:UdpCloseParams{port:7,client:Some("viewer-fixture".into()),key:Some(vec![]),..Default::default()}.encoded()});
    let entry=|event|captures::Entry{stream:"host".into(),clock:0,error:None,event};
    assert_eq!(rows,vec![opened,terminal,link,
        entry(captures::Event::Write(wire(&call),None)),entry(captures::Event::Read(wire(&masked),None)),
        entry(captures::Event::Write(wire(&masked_close),None)),entry(captures::Event::Read(wire(&done),None)),
        entry(captures::Event::Close),captures::Entry{stream:"terminal".into(),clock:0,error:None,event:captures::Event::Close},
        captures::Entry{stream:"link".into(),clock:0,error:None,event:captures::Event::Close},
    ]);
    assert_eq!(markers,vec![0,0,0,0,1,1,0,0,0,0]);
    assert!(!std::fs::read(path).unwrap().windows(KEY.len()).any(|bytes|bytes==KEY));
    std::fs::remove_dir_all(root).unwrap();
}

/// The link's decision as a parent would hear it (ssh.opened): the carrier taken and, on SSH, why UDP was not.
#[test]
#[cfg(feature="capture")]
fn link_decisions_keep_the_complete_transport_and_fallback_reason() {
    use messages::api::{EnvelopeNotify,HostTransport,Notify,SshOpened,notify};
    let root=std::path::PathBuf::from(std::env::var_os("TMPDIR").unwrap()).join(format!("capture-link-{}",std::process::id()));
    std::fs::create_dir(&root).unwrap();let path=root.join("front.rpl.zst");
    let mut writer=captures::Writer::new(File::create_new(&path).unwrap()).unwrap();
    for (stream,kind) in STREAMS {
        writer.push(&captures::Entry{stream:stream.into(),clock:0,error:None,event:captures::Event::Open(captures::Open{kind,name:stream.as_bytes().to_vec(),pid:None})}).unwrap();
    }
    let mut journal=Journal::default();journal.writer=Some((writer,std::time::Instant::now()));
    let values:Vec<_>=[(HostTransport::UDP,None),(HostTransport::SSH,Some("no reply".to_string()))].into_iter().map(|(transport,reason)|{
        let notice=Notify::Ssh(notify::Ssh::Opened(SshOpened{route:1,destination:"server".into(),transport,reason,..Default::default()}));
        let (part,notify)=notice.id();
        Envelope::Notify(EnvelopeNotify{route:0,part,notify,data:notice.encoded()})
    }).collect();
    journal.frames("link",false,&values).unwrap();
    drop(journal);
    let mut reader=captures::Reader::new(File::open(&path).unwrap(),1<<20).unwrap();
    let mut got=Vec::new();
    for _ in 0.. {let Some(mut entry)=reader.next().unwrap() else {break};entry.clock=0;if entry.stream=="link" {got.push(entry);}}
    let entry=|event|captures::Entry{stream:"link".into(),clock:0,error:None,event};
    let mut expected=vec![entry(captures::Event::Open(captures::Open{kind:captures::Kind::FRAMES,name:b"link".to_vec(),pid:None}))];
    expected.extend(values.iter().map(|value|{let mut bytes=Vec::new();messages::wire::sized(&mut bytes,|out|value.write(out));entry(captures::Event::Write(bytes,None))}));
    expected.push(entry(captures::Event::Close));
    assert_eq!(got,expected);
    std::fs::remove_dir_all(root).unwrap();
}
