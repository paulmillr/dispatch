use super::*;
use crate::surface::{Class, Link};
use std::{fs::File, io, os::fd::RawFd, path::PathBuf, sync::{Arc, Mutex}};

fn encoded(envelope: &api::Envelope) -> Vec<u8> {
    let mut bytes = Vec::new();
    messages::wire::sized(&mut bytes, |out| envelope.write(out));
    bytes
}

/// Real protocol source repeated on disk, larger than the entire link allowance. A fake link drains one envelope
/// every third pass. Production surface admission and files' producer must respect its allowance on every send.
#[test]
fn a_large_file_never_exceeds_a_slow_links_budget() {
    if isolation::isolated() { return; }
    struct Slow {
        input: std::collections::VecDeque<api::Envelope>,
        granted: bool,
        queued: std::collections::VecDeque<api::Envelope>,
        held: usize,
        peak: Arc<Mutex<usize>>,
        ticks: usize,
        replica: Option<Replica<filestates::state::Cached>>,
        cache: Cache,
        writer: Option<Writer>,
        restarted: bool,
        chunks: Vec<u64>,
        path: PathBuf,
        change: bool,
        failed: bool,
        expected: Vec<u8>,
        root: Option<api::StateRoot>,
        lease: Option<u64>,
        #[cfg(feature = "capture")]
        tape: Tape,
    }
    const BUDGET: usize = 4 * filestates::state::DATAGRAM;
    impl Link for Slow {
        fn budget(&self, _: u64, class: Class) -> usize { if class == Class::Files { BUDGET - self.held } else { BUDGET } }
        fn descriptors(&self)->Vec<(crate::io::Descriptor,bool,bool)>{Vec::new()}
        fn deadline(&self, now: u64) -> Option<u64> { Some(now) }
        fn receive(&mut self, _: u64, _: &[(bool, bool)]) -> io::Result<Option<Vec<api::Envelope>>> {
            self.ticks += 1;
            if self.ticks % 3 == 0 && let Some(envelope) = self.queued.pop_front() {
                self.held -= encoded(&envelope).len();
                let api::Envelope::Notify(n) = envelope else { unreachable!() };
                let Some(api::Notify::Files(note)) = api::Notify::read(n.part, n.notify, &n.data) else { unreachable!() };
                let piece = filestates::carried(note).unwrap();
                if matches!(piece,filestates::state::Notify::Gone(_)) { self.failed = true; }
                if let filestates::state::Notify::Chunk(chunk) = &piece { self.chunks.push(chunk.index); }
                self.replica.as_mut().unwrap().apply(piece);
                if !self.restarted && self.chunks.len() > self.expected.len() / filestates::state::CHUNK / 3 {
                    let held = self.replica.as_ref().unwrap().progress();
                    drop(self.replica.take());
                    let mut replica = Replica::from(filestates::state::Cached::open(self.writer.as_ref().unwrap().file()?).unwrap());
                    replica.apply(filestates::state::Notify::Root(self.root.clone().unwrap()));
                    assert_eq!(replica.progress(), held);
                    self.replica = Some(replica);
                    self.restarted = true;
                    if self.change {
                        use std::os::unix::fs::FileExt;
                        File::options().write(true).open(&self.path)?.write_all_at(b"x",self.expected.len() as u64-1)?;
                    }
                }
            }
            if self.change && self.failed && self.queued.is_empty() {
                assert!(!self.replica.as_ref().unwrap().complete());
                return Ok(None);
            }
            if self.replica.as_ref().unwrap().complete() && self.queued.is_empty() {
                let root = self.replica.as_ref().unwrap().state().unwrap().root();
                drop(self.replica.take());
                let ticket = self.cache.finish(self.writer.take().unwrap(), root)?;
                assert_eq!(std::fs::read(ticket.path)?, self.expected);
                assert_eq!(self.chunks, (0..self.expected.len().div_ceil(filestates::state::CHUNK) as u64).collect::<Vec<_>>());
                assert!(self.restarted);
                assert!(self.lease.is_some());
                return Ok(None);
            }
            assert!(self.ticks < 1_000_000, "file transfer stopped progressing");
            let input = if self.granted || self.input.len() > 1 { self.input.pop_front() } else { None };
            #[cfg(feature = "capture")]
            if let Some(envelope) = &input && let Some(writer) = self.tape.writer.borrow_mut().as_mut() {
                writer.frames("link", self.tape.clock(), true, &encoded(envelope)).unwrap();
            }
            Ok(Some(input.into_iter().collect()))
        }
        fn send(&mut self, _: u64, envelopes: Vec<api::Envelope>) -> io::Result<()> {
            for envelope in envelopes {
                #[cfg(feature = "capture")]
                if let Some(writer) = self.tape.writer.borrow_mut().as_mut() { writer.frames("link", self.tape.clock(), false, &encoded(&envelope)).unwrap(); }
                match &envelope {
                    api::Envelope::Result(r) if r.call == 0 => {
                        assert_eq!(r.outcome, api::Outcome::Ok(api::PermissionGrant { capabilities: vec!["file.text".into()] }.encoded()));
                        self.granted = true;
                    }
                    api::Envelope::Result(r) if r.call == 1 => {
                        let api::Outcome::Ok(bytes) = &r.outcome else { panic!("{:?}", r.outcome) };
                        let value = commands::FilesRead::read_result(bytes).unwrap();
                        let root = value.root.expect("a helper read advertises its state");
                        assert_eq!(value.size, self.expected.len() as u64);
                        self.lease = value.lease;
                        self.replica.as_mut().unwrap().apply(filestates::state::Notify::Root(root.clone()));
                        self.root = Some(root);
                    }
                    _ if Class::of(&envelope) == Class::Files => {
                        self.held += encoded(&envelope).len();
                        let mut peak = self.peak.lock().unwrap();
                        *peak = (*peak).max(self.held);
                        assert!(self.held <= BUDGET, "files producer exceeded link admission");
                        self.queued.push_back(envelope);
                    }
                    _ => {}
                }
            }
            Ok(())
        }
    }
    for (peer,change,name) in [(Peer::Ssh,false,"slow-ssh"),(Peer::Udp,false,"slow-udp"),(Peer::Ssh,true,"changed-ssh"),(Peer::Udp,true,"changed-udp")] {
        let root = super::super::tests::scratch(name);
        let path = root.join("source");
        let source = include_bytes!("../../../Cargo.toml");
        let mut file = File::create(&path).unwrap();
        use std::io::Write;
        for _ in 0..1024 { file.write_all(source).unwrap(); }
        drop(file);
        let expected = std::fs::read(&path).unwrap();
        assert!(expected.len() > BUDGET * 100);
        let mut cache = Cache::open(&root.join("cache"), 0, std::sync::Arc::new(super::super::source::Native::default())).unwrap();
        let Open::Pending(writer) = cache.begin(APP, Spec { digest: None, host: "source".into(), path: "/file".into(), revision: vec![1], length: expected.len() as u64 }).unwrap() else { unreachable!() };
        let replica = Some(Replica::from(filestates::state::Cached::open(writer.file().unwrap()).unwrap()));
        let peak = Arc::new(Mutex::new(0));
        let input = api::Envelope::Call(api::EnvelopeCall { route: 0, call: 1, part: PART, command: commands::FilesRead::ID,
            params: api::FilesReadParams { object: 7, path: path.clone().into_os_string().into_encoded_bytes(), ..Default::default() }.encoded() });
        let grant = api::Envelope::Call(api::EnvelopeCall { route: 0, call: 0, part: commands::PermissionSet::PART, command: commands::PermissionSet::ID, params: api::PermissionGrant { capabilities: vec!["file.text".into()] }.encoded() });
        let link = Slow { input: [grant, input].into(), granted: false, queued: Default::default(), held: 0, peak: peak.clone(), ticks: 0,
            replica, cache, writer: Some(writer), restarted: false, chunks: vec![], path, change, failed:false, expected, root: None, lease: None,
            #[cfg(feature = "capture")]
            tape: Tape::named(&format!("{name}.rpl.zst")) };
        crate::surface::serve(link, crate::ssh::Provider::default(), peer).unwrap();
        assert!(*peak.lock().unwrap() > BUDGET / 2);
        std::fs::remove_dir_all(root).unwrap();
    }
}

/// An exec channel to a real second helper, with the bootstrap's start marker. Cancellation closes and joins only
/// the thread this transport started; the lease publishes completion after its helper has ended.
struct Remote;
#[cfg(feature = "capture")]
struct Trace { pipe: crate::surface::Pipe, tape: Tape }
#[cfg(feature = "capture")]
impl Trace {
    fn new(input: File, output: File, paced: bool, name: &str) -> io::Result<Self> {
        Ok(Self { pipe: crate::surface::Pipe::new(input,output,None,paced)?, tape:Tape::named(name) })
    }
    fn record(&self, read: bool, envelopes: &[api::Envelope]) -> io::Result<()> {
        if let Some(writer) = self.tape.writer.borrow_mut().as_mut() {
            for envelope in envelopes { writer.frames("link",self.tape.clock(),read,&encoded(envelope))?; }
        }
        Ok(())
    }
}
#[cfg(feature = "capture")]
impl Link for Trace {
    fn budget(&self, now: u64, class: Class) -> usize { self.pipe.budget(now,class) }
    fn descriptors(&self)->Vec<(crate::io::Descriptor,bool,bool)>{self.pipe.descriptors()}
    fn deadline(&self, now: u64) -> Option<u64> { self.pipe.deadline(now) }
    fn receive(&mut self, now: u64, ready: &[(bool,bool)]) -> io::Result<Option<Vec<api::Envelope>>> {
        let envelopes = self.pipe.receive(now,ready)?;
        if let Some(envelopes) = &envelopes { self.record(true,envelopes)?; }
        Ok(envelopes)
    }
    fn send(&mut self, now: u64, envelopes: Vec<api::Envelope>) -> io::Result<()> {
        self.record(false,&envelopes)?;
        self.pipe.send(now,envelopes)
    }
    fn end(&mut self, now: u64) { self.pipe.end(now); }
}
impl crate::ssh::Transport for Remote {
    fn exec(&self, _: String) -> crate::ssh::Future<crate::ssh::Channel> {
        Box::pin(async {
            let (client,mut server) = UnixStream::pair()?;
            client.set_nonblocking(true)?;
            let stop = client.try_clone()?;
            let eof = client.try_clone()?;
            let task = Arc::new(Mutex::new(None::<std::thread::JoinHandle<()>>));
            let joined = task.clone();
            let (lease,events) = crate::ssh::Lease::new(move || {
                let _ = stop.shutdown(std::net::Shutdown::Both);
                if let Some(task) = joined.lock().unwrap().take() { task.join().unwrap(); }
            },move || eof.shutdown(std::net::Shutdown::Write))?;
            *task.lock().unwrap() = Some(std::thread::spawn(move || {
                use std::io::Write;
                server.write_all(b"DISPATCH_START\n").unwrap();
                let input = File::from(std::os::fd::OwnedFd::from(server.try_clone().unwrap()));
                let output = File::from(std::os::fd::OwnedFd::from(server));
                #[cfg(feature = "capture")]
                let result = crate::surface::serve(Trace::new(input,output,true,"stream-source.rpl.zst").unwrap(),crate::ssh::Provider::default(),Peer::Ssh);
                #[cfg(not(feature = "capture"))]
                let result = crate::surface::local(input,output,crate::ssh::Provider::default(),Peer::Ssh);
                events.finish(if result.is_ok() { crate::ssh::Exit::Status(0) } else { crate::ssh::Exit::Lost });
            }));
            Ok(crate::ssh::Channel { input:File::from(std::os::fd::OwnedFd::from(client.try_clone()?)), output:File::from(std::os::fd::OwnedFd::from(client)), lease, peer:Err("a test channel has no host address".into()) })
        })
    }
}

fn remote(_: &api::SshOpenParams, _: crate::ssh::Ask) -> io::Result<Box<dyn crate::ssh::Transport>> { Ok(Box::new(Remote)) }

/// The app sees only its own helper's copy, after its files part has received and verified the host's stream. The
/// source's metadata/path never escapes to the app; releasing the returned path releases the local copy's lease.
#[test]
fn a_host_read_returns_a_local_leased_copy() {
    if isolation::isolated() { return; }
    let root = super::super::tests::scratch("host-read");
    let source = root.join("source");
    let bytes = include_bytes!("../../../Cargo.toml").repeat(512);
    std::fs::write(&source,&bytes).unwrap();
    let (mut app,server) = UnixStream::pair().unwrap();
    app.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
    let stop = app.try_clone().unwrap();
    let input = File::from(std::os::fd::OwnedFd::from(server.try_clone().unwrap()));
    let output = File::from(std::os::fd::OwnedFd::from(server));
    let task = Some(std::thread::spawn(move || {
        #[cfg(feature = "capture")]
        { crate::surface::serve(Trace::new(input,output,false,"stream-local.rpl.zst").unwrap(),crate::ssh::Provider { open: std::sync::Arc::new(remote), ..Default::default() },Peer::App) }
        #[cfg(not(feature = "capture"))]
        { crate::surface::local(input,output,crate::ssh::Provider { open: std::sync::Arc::new(remote), ..Default::default() },Peer::App) }
    }));
    let mut server = Serving { stop,task };
    #[cfg(feature = "capture")]
    let tape = Tape::named("stream-parent.rpl.zst");
    let send = |app: &mut UnixStream,route,call,part,command,params| {
        let envelope = api::Envelope::Call(api::EnvelopeCall { route,call,part,command,params });
        let bytes = encoded(&envelope);
        app.write_all(&bytes).unwrap();
        #[cfg(feature = "capture")]
        if let Some(writer) = tape.writer.borrow_mut().as_mut() { writer.frames("link",tape.clock(),true,&bytes).unwrap(); }
    };
    let mut buffer = Vec::new();
    let mut result = |app: &mut UnixStream,call| {
        for _ in 0.. {
            let mut bytes = [0;16384];
            let count = match app.read(&mut bytes) { Err(e) if e.kind() == io::ErrorKind::Interrupted => continue, result => result.unwrap() };
            assert!(count > 0,"helper ended: {:?}",server.close());
            buffer.extend_from_slice(&bytes[..count]);
            #[cfg(feature = "capture")]
            let got = tape.take(&mut buffer);
            #[cfg(not(feature = "capture"))]
            let got = crate::surface::envelopes(&mut buffer).unwrap();
            for envelope in got {
                if let api::Envelope::Result(r) = envelope && r.call == call { return r.outcome }
            }
        }
        unreachable!()
    };
    send(&mut app,0,1,commands::SshOpen::PART,commands::SshOpen::ID,api::SshOpenParams { destination:"host".into(), server:Some("helper".into()), pipe:Some(true), permission:crate::parts::permission::fixture::grant(), ..Default::default() }.encoded());
    let Outcome::Ok(value) = result(&mut app,1) else { panic!("host failed to open") };
    let route = commands::SshOpen::read_result(&value).unwrap().route;
    send(&mut app,route,2,PART,commands::FilesRead::ID,api::FilesReadParams { object:9,path:source.clone().into_os_string().into_encoded_bytes(), ..Default::default() }.encoded());
    let Outcome::Ok(value) = result(&mut app,2) else { panic!("host read failed") };
    let got = commands::FilesRead::read_result(&value).unwrap();
    let path = PathBuf::from(std::ffi::OsString::from_vec(got.path.clone()));
    assert_eq!((got.root,got.size,got.lease,std::fs::read(&path).unwrap()),(None,0,None,bytes.clone()));
    let revision = got.revision.expect("the remote read returns its source revision");
    assert!(path.starts_with(super::super::root().unwrap()));
    assert_ne!(path,source);
    send(&mut app,route,3,PART,commands::FilesRelease::ID,api::FilesReleaseParams { path:got.path, ..Default::default() }.encoded());
    assert_eq!(result(&mut app,3),Outcome::Ok(Vec::new()));
    assert!(!path.exists());
    // A missing host source fails as a read, without exposing a remote path.
    send(&mut app,route,4,PART,commands::FilesRead::ID,api::FilesReadParams { object:10,path:root.join("absent").into_os_string().into_encoded_bytes(), ..Default::default() }.encoded());
    assert!(matches!(result(&mut app,4),Outcome::Error(_)));
    assert!(!path.exists());
    for (call,offset,length) in [(5,7,Some(1001)),(7,bytes.len() as u64-7,Some(100)),(9,bytes.len() as u64+1,Some(10))] {
        send(&mut app,route,call,PART,commands::FilesRead::ID,api::FilesReadParams { object:11,path:source.clone().into_os_string().into_encoded_bytes(),offset,length,revision:Some(revision.clone()), blob:None }.encoded());
        let Outcome::Ok(value) = result(&mut app,call) else { panic!("host window failed") };
        let read = commands::FilesRead::read_result(&value).unwrap();
        let path = PathBuf::from(std::ffi::OsString::from_vec(read.path.clone()));
        let end = (offset+length.unwrap()).min(bytes.len() as u64) as usize;
        assert_eq!((read.root,read.size,read.lease,read.revision,std::fs::read(&path).unwrap()),(None,0,None,Some(revision.clone()),bytes[offset.min(bytes.len() as u64) as usize..end].to_vec()));
        assert!(path.starts_with(super::super::root().unwrap()));
        send(&mut app,route,call+1,PART,commands::FilesRelease::ID,api::FilesReleaseParams { path:read.path, ..Default::default() }.encoded());
        assert_eq!(result(&mut app,call+1),Outcome::Ok(Vec::new()));
        assert!(!path.exists());
    }
    std::fs::write(&source,b"changed").unwrap();
    send(&mut app,route,11,PART,commands::FilesRead::ID,api::FilesReadParams { object:12,path:source.into_os_string().into_encoded_bytes(),revision:Some(revision),..Default::default() }.encoded());
    assert!(matches!(result(&mut app,11),Outcome::Error(e) if e.starts_with("changed")));
    drop(app);
    server.close().unwrap().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

/// An image a terminal on a host shows reaches the app as a file read does (spec "Pty state machine", "kitty images": the state names
/// it, its bytes go by the files stream): its view's state names it by hash, files.read with that view and hash (no
/// path, no files grant: the connection's grant is the shell's alone) answers with the app's helper's verified local
/// copy of it, and a hash no view of the connection shows is refused.
#[test]
fn a_hosts_view_image_reaches_the_app_as_a_local_copy() {
    if isolation::isolated() { return; }
    use api::permission_capability_names as cap;
    let (mut app,server) = UnixStream::pair().unwrap();
    app.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
    let stop = app.try_clone().unwrap();
    let input = File::from(std::os::fd::OwnedFd::from(server.try_clone().unwrap()));
    let output = File::from(std::os::fd::OwnedFd::from(server));
    let task = Some(std::thread::spawn(move || {
        #[cfg(feature = "capture")]
        { crate::surface::serve(Trace::new(input,output,false,"stream-image-local.rpl.zst").unwrap(),crate::ssh::Provider { open: std::sync::Arc::new(remote), ..Default::default() },Peer::App) }
        #[cfg(not(feature = "capture"))]
        { crate::surface::local(input,output,crate::ssh::Provider { open: std::sync::Arc::new(remote), ..Default::default() },Peer::App) }
    }));
    let mut server = Serving { stop,task };
    let send = |app: &mut UnixStream,route,call,part,command,params| {
        app.write_all(&encoded(&api::Envelope::Call(api::EnvelopeCall { route,call,part,command,params }))).unwrap();
    };
    // What the app is sent, until `done` holds for one of them: that one.
    let mut buffer = Vec::new();
    let mut until = |app: &mut UnixStream, done: &mut dyn FnMut(&api::Envelope) -> bool| -> api::Envelope {
        loop {
            let mut bytes = [0;16384];
            let count = match app.read(&mut bytes) { Err(e) if e.kind() == io::ErrorKind::Interrupted => continue, result => result.unwrap() };
            assert!(count > 0,"helper ended: {:?}",server.close());
            buffer.extend_from_slice(&bytes[..count]);
            if let Some(envelope) = crate::surface::envelopes(&mut buffer).unwrap().into_iter().find(|e| done(e)) { return envelope }
        }
    };
    let result = |call: u64| move |e: &api::Envelope| matches!(e, api::Envelope::Result(r) if r.call == call);
    let outcome = |e: api::Envelope| { let api::Envelope::Result(r) = e else { unreachable!() }; r.outcome };
    let permission = Some(api::PermissionDecision { capabilities: Some(vec![cap::SHELL_LIFECYCLE.into()]) });
    send(&mut app,0,1,commands::SshOpen::PART,commands::SshOpen::ID,api::SshOpenParams { destination:"host".into(), server:Some("helper".into()), pipe:Some(true), permission, ..Default::default() }.encoded());
    let Outcome::Ok(value) = outcome(until(&mut app,&mut result(1))) else { panic!("host failed to open") };
    let route = commands::SshOpen::read_result(&value).unwrap().route;
    send(&mut app,route,2,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams { features:None, object:1, key:api::MuxKey::Backends }.encoded());
    let backends = until(&mut app,&mut |e| matches!(e, api::Envelope::Notify(n) if matches!(api::Notify::read(n.part,n.notify,&n.data), Some(api::Notify::Mux(notify::Mux::Backends(_))))));
    let api::Envelope::Notify(n) = backends else { unreachable!() };
    let Some(api::Notify::Mux(notify::Mux::Backends(b))) = api::Notify::read(n.part,n.notify,&n.data) else { unreachable!() };
    let native = b.backends.backends.iter().find(|b| b.kind == api::MuxKind::NATIVE).expect("the host's native terminals").id;
    // The program prints its image once its view takes images (before, the terminal reads none).
    let program = r"IFS= read -r line; printf '\033_Ga=T,f=32,s=1,v=1,i=7,c=4,r=2,q=2;/wAA/w==\033\\'; exec sleep 60";
    send(&mut app,route,3,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams { parent:native, command:Some(program.into()), ..Default::default() }.encoded());
    let Outcome::Ok(value) = outcome(until(&mut app,&mut result(3))) else { panic!("the program's terminal") };
    let pane = commands::MuxCreate::read_result(&value).unwrap().pane;
    send(&mut app,route,4,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams { object:5, pane, grid:None,above:None }.encoded());
    assert_eq!(outcome(until(&mut app,&mut result(4))),Outcome::Ok(Vec::new()));
    send(&mut app,route,5,commands::PtySettings::PART,commands::PtySettings::ID,api::PtySettingsParams { object:5, images:true, cell_width:10, cell_height:20, ..Default::default() }.encoded());
    assert_eq!(outcome(until(&mut app,&mut result(5))),Outcome::Ok(Vec::new()));
    send(&mut app,route,6,commands::PtySend::PART,commands::PtySend::ID,api::PtySendParams { object:5, bytes:b"\n".to_vec() }.encoded());
    let mut image = None;
    until(&mut app,&mut |e| {
        if let api::Envelope::Notify(n) = e && let Some(api::Notify::Pty(notify::Pty::State(update))) = api::Notify::read(n.part,n.notify,&n.data)
            && let Some(state) = update.state && update.object == 5 { image = state.images.first().cloned(); }
        image.is_some()
    });
    let image = image.unwrap();
    assert_eq!((image.size,image.width,image.height,image.cols,image.rows),(4,1,1,4,2));
    let read = |object,hash: Vec<u8>| api::FilesReadParams { object, blob:Some(api::FilesBlobSource { view:5, hash }), ..Default::default() }.encoded();
    send(&mut app,route,7,PART,commands::FilesRead::ID,read(9,image.hash.clone()));
    let Outcome::Ok(value) = outcome(until(&mut app,&mut result(7))) else { panic!("the view's image") };
    let got = commands::FilesRead::read_result(&value).unwrap();
    let path = PathBuf::from(std::ffi::OsString::from_vec(got.path.clone()));
    let bytes = std::fs::read(&path).unwrap();
    // What the app gets: a leased local copy of exactly the image's bytes (an app-facing read has no stream root, lease
    // or revision; its size is the copy's).
    assert_eq!((got.root.is_none(),got.lease,got.revision,bytes.clone()),(true,None,None,vec![255,0,0,255]));
    assert_eq!(messages::sha256::hash(&bytes).to_vec(),image.hash);
    assert!(path.starts_with(super::super::root().unwrap()));
    send(&mut app,route,8,PART,commands::FilesRelease::ID,api::FilesReleaseParams { path:got.path, ..Default::default() }.encoded());
    assert_eq!(outcome(until(&mut app,&mut result(8))),Outcome::Ok(Vec::new()));
    assert!(!path.exists());
    // A window of it, as a file's.
    send(&mut app,route,9,PART,commands::FilesRead::ID,api::FilesReadParams { object:10, offset:1, length:Some(2), blob:Some(api::FilesBlobSource { view:5, hash:image.hash.clone() }), ..Default::default() }.encoded());
    let Outcome::Ok(value) = outcome(until(&mut app,&mut result(9))) else { panic!("a window of the view's image") };
    let got = commands::FilesRead::read_result(&value).unwrap();
    assert_eq!(std::fs::read(PathBuf::from(std::ffi::OsString::from_vec(got.path.clone()))).unwrap(),vec![0,0]);
    send(&mut app,route,10,PART,commands::FilesRelease::ID,api::FilesReleaseParams { path:got.path, ..Default::default() }.encoded());
    assert_eq!(outcome(until(&mut app,&mut result(10))),Outcome::Ok(Vec::new()));
    send(&mut app,route,11,PART,commands::FilesRead::ID,read(11,vec![7;32]));
    assert!(matches!(outcome(until(&mut app,&mut result(11))),Outcome::Error(why) if why.starts_with("permission_denied")));
    drop(app);
    server.close().unwrap().unwrap();
}
