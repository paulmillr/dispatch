//! Upstream helper/limits.test.rs at the surviving multi-socket owner: UDP discovery.
use super::*;
use crate::udp::{Stream,way::Way,conn,key::Key};
use ssp::transport::Role;

struct SocketPath(std::path::PathBuf);
impl Drop for SocketPath {fn drop(&mut self){let _=fs::remove_file(&self.0);}}
fn server()->(SocketPath,Server) {
    static NEXT:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
    let path=isolation::sockets().join(format!("discovery-limit-{}-{}",std::process::id(),NEXT.fetch_add(1,std::sync::atomic::Ordering::Relaxed)));
    let guard=SocketPath(path.clone());let listener=UnixListener::bind(&path).unwrap();
    let socket=std::net::UdpSocket::bind("127.0.0.1:0").unwrap();let port=socket.local_addr().unwrap().port();
    let key=Key([7;16]);let way=Way::udp(key,Role::Server,conn::CONFIG,None).unwrap();
    (guard,Server::new(Stream::server(socket,way).unwrap(),Some(listener),port,key,None).unwrap())
}
fn step(server:&mut Server,now:u64) {
    let mut ready=vec![(false,false),(true,false)];ready.extend(vec![(true,true);server.clients.len()]);
    assert!(server.receive(now,&ready).unwrap().is_some());
}

#[test]
fn discovery_connections_are_bounded_refused_and_reclaimed() {
    let (path,mut server)=server();server.limits.connections=2;
    let mut clients=(0..3).map(|_|UnixStream::connect(&path.0).unwrap()).collect::<Vec<_>>();
    step(&mut server,0);assert_eq!(server.clients.len(),3,"two clients and one bounded refusal");
    step(&mut server,1);assert_eq!(server.clients.len(),2);
    let mut bytes=Vec::new();clients[2].read_to_end(&mut bytes).unwrap();
    assert!(matches!(surface::envelopes(&mut bytes).unwrap().as_slice(),[Envelope::Result(r)] if r.call==0&&matches!(&r.outcome,Outcome::Error(why) if why.starts_with("busy:"))));
    // A peer's close shows once no other copy of its socket is open: a process another test forks meanwhile holds one
    // until it execs (close-on-exec), so the close may take a few steps.
    drop(clients.remove(0));
    let until=std::time::Instant::now()+std::time::Duration::from_secs(5);
    for _ in 0.. {step(&mut server,2);if server.clients.len()==1||std::time::Instant::now()>until{break}std::thread::sleep(std::time::Duration::from_millis(1));}
    assert_eq!(server.clients.len(),1);
    let _next=UnixStream::connect(&path.0).unwrap();step(&mut server,3);assert_eq!(server.clients.len(),2);
}

#[test]
fn discovery_idle_frames_expire_only_under_pressure() {
    let (path,mut server)=server();server.limits.connections=4;server.limits.idle=60;
    let mut clients=vec![UnixStream::connect(&path.0).unwrap()];
    clients[0].write_all(&[0xff]).unwrap();step(&mut server,0);step(&mut server,1);
    step(&mut server,1000);assert_eq!(server.clients.len(),1);assert!(server.clients[0].timed.is_none());
    clients.extend((0..2).map(|_|UnixStream::connect(&path.0).unwrap()));step(&mut server,1001);
    assert_eq!(server.clients.len(),3);assert!(server.clients.iter().all(|c|c.timed==Some((1001,1001))));
    step(&mut server,1061);assert!(server.clients.is_empty());
    let mut healthy=UnixStream::connect(&path.0).unwrap();let mut request=Vec::new();
    messages::wire::sized(&mut request,|out|Envelope::Call(EnvelopeCall{route:0,call:9,part:commands::UdpOpen::PART,command:commands::UdpOpen::ID,params:api::UdpOpenParams::default().encoded()}).write(out));
    healthy.write_all(&request).unwrap();step(&mut server,1062);step(&mut server,1063);
    let mut bytes=Vec::new();healthy.read_to_end(&mut bytes).unwrap();
    assert!(matches!(surface::envelopes(&mut bytes).unwrap().as_slice(),[Envelope::Result(r)] if r.call==9&&matches!(r.outcome,Outcome::Ok(_))));
}

#[test]
fn trickling_a_discovery_frame_does_not_extend_its_total_deadline() {
    let (socket,_peer)=UnixStream::pair().unwrap();
    let socket=crate::io::Resource::open(crate::tape::Tape::default(),"limit-test".into(),Some(socket)).unwrap();
    let mut bytes=Vec::new();messages::wire::varint(&mut bytes,100);
    let mut client=Client{socket,bytes,reply:None,timed:Some((100,100)),received:0,reserved:0,refused:false};
    let limits=DiscoveryLimits{connections:4,idle:60,rate:1000,..Default::default()};
    assert_eq!(client.deadline(&limits),Some(160));
    client.traffic(159);assert_eq!(client.deadline(&limits),Some(219));
    client.traffic(218);assert_eq!(client.deadline(&limits),Some(260),"the frame gets only its size/rate allowance");
}

/// Upstream helper/core/src/helper/limits.test.rs:394-423 at the discovery listener: a large frame past the
/// input budget and past its client's share is read whole, dropped and answered busy; a small request is served
/// meanwhile, and the first frame, admitted while it arrived, completes.
#[test]
fn large_frames_past_the_input_budget_are_refused_beyond_each_connections_share() {
    let (path,mut server)=server();server.limits.input=1<<20;
    let large=|call,size|{
        let mut bytes=Vec::new();messages::wire::sized(&mut bytes,|out|Envelope::Call(EnvelopeCall{route:7,call,part:commands::UdpOpen::PART,command:commands::UdpOpen::ID,
            params:api::UdpOpenParams{client:Some("x".repeat(size)),..Default::default()}.encoded()}).write(out));bytes
    };
    // The test is the listener's only reader: writes never block, the server steps between them.
    let send=|socket:&mut UnixStream,server:&mut Server,bytes:&[u8]|{
        socket.set_nonblocking(true).unwrap();let mut sent=0;
        for _ in 0..100_000 {
            if sent==bytes.len(){return}
            match socket.write(&bytes[sent..]){Ok(n)=>sent+=n,Err(e)if e.kind()==io::ErrorKind::WouldBlock=>{},Err(e)=>panic!("{e}")}
            step(server,0);
        }
        panic!("the server never took the frame");
    };
    let answer=|socket:&mut UnixStream,server:&mut Server|->Envelope{
        socket.set_nonblocking(true).unwrap();let (mut bytes,mut chunk)=(Vec::new(),vec![0;4096]);
        for _ in 0..1000 {
            step(server,0);
            if let Ok(n)=socket.read(&mut chunk){bytes.extend_from_slice(&chunk[..n])}
            if let Some(envelope)=surface::envelopes(&mut bytes).unwrap().pop(){return envelope}
        }
        panic!("no answer")
    };
    let mut first=UnixStream::connect(&path.0).unwrap();step(&mut server,0);
    let request=large(1,700_000);
    send(&mut first,&mut server,&request[..300_000]);
    assert_eq!(server.clients.iter().map(|c|c.reserved).sum::<u64>(),frame(&request).unwrap().0,"its announced length is reserved");
    // 700 kB announced by `first`, and 600 kB more is past 1 MiB and past this client's half of it: read whole,
    // dropped, answered busy.
    let mut second=UnixStream::connect(&path.0).unwrap();step(&mut server,0);
    send(&mut second,&mut server,&large(2,600_000));
    assert!(server.clients.iter().all(|c|c.bytes.len()<=300_000+PREFIX),"a refused body is never kept");
    let Envelope::Result(result)=answer(&mut second,&mut server)else{panic!("a refusal")};
    assert_eq!((result.route,result.call),(7,2));
    assert!(matches!(&result.outcome,Outcome::Error(why)if why.starts_with("busy:")&&why.contains("too many large requests")),"{:?}",result.outcome);
    // A small request is served meanwhile (a discovery client asks once and is closed after its answer, so on a new one).
    let mut healthy=UnixStream::connect(&path.0).unwrap();step(&mut server,0);
    send(&mut healthy,&mut server,&large(3,10));
    assert!(matches!(answer(&mut healthy,&mut server),Envelope::Result(EnvelopeResult{call:3,outcome:Outcome::Ok(_),..})));
    // The first frame, admitted while it arrived, completes and gives its reservation back.
    send(&mut first,&mut server,&request[300_000..]);
    assert!(matches!(answer(&mut first,&mut server),Envelope::Result(EnvelopeResult{call:1,outcome:Outcome::Ok(_),..})));
    assert_eq!(server.clients.iter().map(|c|c.reserved).sum::<u64>(),0);
}

/// Upstream limits.test.rs:487-499.
#[test]
fn a_large_frame_is_admitted_within_the_budget_or_its_fair_share() {
    let limits=DiscoveryLimits{input:1<<20,..Default::default()};
    assert!(limits.admits(65_536,u64::MAX/2,63),"small frames always");
    assert!(limits.admits(700_000,300_000,1));
    // 1 MiB among two holders: 512 KiB each.
    assert!(limits.admits(500_000,700_000,1));
    assert!(!limits.admits(600_000,700_000,1));
    // Among five, a fifth.
    assert!(limits.admits(200_000,900_000,4));
    assert!(!limits.admits(300_000,900_000,4));
}
