use super::*;
use filestates::state::{Recovery, State};
use std::os::unix::ffi::OsStringExt;

fn root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("dispatch-stream-{}-{name}",std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn read(call: u64) -> Envelope {
    Envelope::Call(api::EnvelopeCall { route:9,call,part:PART,command:commands::FilesRead::ID,
        params:api::FilesReadParams { object:7,path:b"/remote/source".to_vec(), ..Default::default() }.encoded() })
}

/// The full digest a serving helper says of `bytes` (filestates `Digest`: over each chunk's full SHA-256).
fn digest(bytes: &[u8]) -> filestates::state::Digest {
    let mut digest = messages::sha256::State::new();
    for chunk in bytes.chunks(filestates::state::CHUNK) { digest.update(&messages::sha256::hash(chunk)); }
    digest.finish()
}

fn answer(stream: &mut Stream, state: &State, out: &mut Out) {
    let Notify::Root(root) = state.announce(7) else { unreachable!() };
    let info = api::FilesReadResult { path:b"/remote/cache/file".to_vec(),lease:Some(root.version),size:state.bytes().len() as u64,root:Some(root),
        digest:Some(digest(&state.bytes()).to_vec()), ..Default::default() };
    let mut value = Vec::new();commands::FilesRead::write_result(&info,&mut value);
    let own = stream.receive[&(9,7)].own;
    assert!(stream.heard(9,&Envelope::Result(api::EnvelopeResult { route:9,call:own,outcome:Outcome::Ok(value) }),0,out));
}

fn wait(stream: &mut Stream, out: &mut Out) {
    stream.step(0,out).unwrap();
    {let(fd,write)=stream.descriptor().unwrap();crate::io::wait(&[(fd.host().unwrap(),write)],None)};
    stream.step(0,out).unwrap();
}

#[test]
/// Another session's partial copy of the same bytes (its source said their full digest) is gone on with.
fn a_host_receiver_resumes_a_partial_and_releases_after_cleanup() {
    let root = root("resume");
    let bytes = include_bytes!("../../../Cargo.toml");
    let state = State::new(20,bytes);
    let mut revision = state.root().to_vec();revision.extend((bytes.len() as u64).to_le_bytes());
    let mut cache = Cache::open(&root.join("cache"),0,std::sync::Arc::new(super::super::source::Native::default())).unwrap();
    let super::super::cache::Open::Pending(mut writer) = cache.begin(super::super::APP,Spec { digest: Some(digest(bytes)), host:cache_host(9,true),path:"/remote/source".into(),revision,length:bytes.len() as u64 }).unwrap() else { unreachable!() };
    writer.put(0,state.chunk(0).unwrap()).unwrap();
    drop(writer);drop(cache);
    let mut stream = Stream::new(&root.join("cache"),std::sync::Arc::new(super::super::source::Native::default())).unwrap();
    let mut out = Out::default();
    assert_eq!(stream.relay(read(1),0,&mut out),None);
    answer(&mut stream,&state,&mut out);
    assert_eq!((stream.busy.is_none(), stream.queue.len(), stream.deadline(0)), (true, 1, Some(0)), "work queued by heard must wake the loop without a receiver timer");
    wait(&mut stream,&mut out);
    assert_eq!(stream.receive[&(9,7)].replica.as_ref().unwrap().progress(),(1,state.len()));
    for index in 1..state.len() {
        let piece = api::Notify::Files(filestates::carry(Notify::Chunk(api::StateChunk { object:7,index:index as u64,data:state.chunk(index).unwrap().to_vec() })));
        let (part,notify) = piece.id();
        assert!(stream.heard(9,&Envelope::Notify(api::EnvelopeNotify { route:9,part,notify,data:piece.encoded() }),0,&mut out));
    }
    assert_eq!((stream.busy.is_none(), stream.queue.len(), stream.deadline(0)), (true, 1, Some(0)), "completion queues cache finalization after the part's step");
    wait(&mut stream,&mut out);
    let [Envelope::Result(result)] = &out.envelopes[..] else { panic!("{:?}",out.envelopes) };
    assert_eq!((result.route,result.call),(9,1));
    let Outcome::Ok(bytes) = &result.outcome else { panic!("{:?}",result.outcome) };
    let info = commands::FilesRead::read_result(bytes).unwrap();
    let path = PathBuf::from(std::ffi::OsString::from_vec(info.path.clone()));
    assert_eq!((info.root,info.size,info.lease,std::fs::read(&path).unwrap()),(None,0,None,include_bytes!("../../../Cargo.toml").to_vec()));
    out.envelopes.clear();
    assert_eq!(stream.relay(Envelope::Call(api::EnvelopeCall { route:9,call:2,part:PART,command:commands::FilesRelease::ID,
        params:api::FilesReleaseParams { path:info.path,..Default::default() }.encoded() }),0,&mut out),None);
    assert!(out.envelopes.is_empty(),"a release replies only after its cache transaction");
    wait(&mut stream,&mut out);
    assert_eq!(out.envelopes,vec![Envelope::Result(api::EnvelopeResult { route:9,call:2,outcome:Outcome::Ok(Vec::new()) })]);
    assert!(!path.exists());
    stream.end();std::fs::remove_dir_all(root).unwrap();
}

/// A host starts streaming without waiting for an ack (spec "Files stream"). These chunks should complete the
/// read even when they arrive in the same receive pass as its metadata, before the cache worker opens the file.
#[test]
fn the_initial_file_chunks_survive_cache_opening() {
    let root = root("initial-file-chunks");
    let bytes = include_bytes!("../../../Cargo.toml");
    let state = State::new(1, bytes);
    let mut stream = Stream::new(&root.join("cache"), std::sync::Arc::new(super::super::source::Native::default())).unwrap();
    let mut out = Out::default();
    stream.relay(read(1), 0, &mut out);
    answer(&mut stream, &state, &mut out);
    for index in 0..state.len() {
        let note = api::Notify::Files(filestates::carry(Notify::Chunk(api::StateChunk {
            object: 7, index: index as u64, data: state.chunk(index).unwrap().to_vec(),
        })));
        let (part, notify) = note.id();
        assert!(stream.heard(9, &Envelope::Notify(api::EnvelopeNotify { route: 9, part, notify, data: note.encoded() }), 0, &mut out));
    }
    wait(&mut stream, &mut out);
    if stream.busy.is_some() {
        let (fd, write) = stream.descriptor().unwrap();
        crate::io::wait(&[(fd.host().unwrap(), write)], None);
        stream.step(0, &mut out).unwrap();
    }
    let local = out.envelopes.iter().find_map(|e| match e {
        Envelope::Result(r) if r.route == 9 && r.call == 1 => match &r.outcome {
            Outcome::Ok(bytes) => commands::FilesRead::read_result(bytes).map(|r| r.path), _ => None,
        },
        _ => None,
    });
    let local = local.map(|path| std::fs::read(PathBuf::from(std::ffi::OsString::from_vec(path))).unwrap());
    stream.end();
    std::fs::remove_dir_all(root).unwrap();
    assert_eq!(local.as_deref(), Some(bytes.as_slice()), "the first flight completes the verified local copy without a resend");
}

#[test]
fn late_work_and_roots_cannot_rekey_a_new_read() {
    let root = root("rekey");
    let old = State::new(20,include_bytes!("../../../Cargo.toml"));
    let new = State::new(21,include_bytes!("../../../README.md"));
    let mut stream = Stream::new(&root.join("cache"),std::sync::Arc::new(super::super::source::Native::default())).unwrap();
    let mut out = Out::default();
    stream.relay(read(1),0,&mut out);answer(&mut stream,&old,&mut out);
    stream.relay(read(2),0,&mut out);answer(&mut stream,&new,&mut out);
    out.envelopes.clear();
    wait(&mut stream,&mut out); // Old open completes; the next one is only submitted.
    assert!(stream.receive[&(9,7)].replica.is_none());
    {let(fd,write)=stream.descriptor().unwrap();crate::io::wait(&[(fd.host().unwrap(),write)],None)};stream.step(0,&mut out).unwrap();
    let before = stream.receive[&(9,7)].replica.as_ref().unwrap().have(7);
    let rootnote = |state: &State| {
        let note = api::Notify::Files(filestates::carry(state.announce(7)));let (part,notify) = note.id();
        Envelope::Notify(api::EnvelopeNotify { route:9,part,notify,data:note.encoded() })
    };
    assert!(stream.heard(9,&rootnote(&old),0,&mut out));
    assert_eq!(stream.receive[&(9,7)].replica.as_ref().unwrap().have(7),before);
    let gone = api::Notify::Files(filestates::carry(Notify::Gone(api::StateGone { object:7,version:old.version()+1 })));
    let (part,notify) = gone.id();
    assert!(stream.heard(9,&Envelope::Notify(api::EnvelopeNotify { route:9,part,notify,data:gone.encoded() }),0,&mut out));
    assert_eq!(stream.receive.get(&(9,7)).and_then(|r|r.replica.as_ref()).map(|r|r.have(7)),Some(before),"the old lease's Gone cannot end a newer read");
    assert!(out.envelopes.is_empty());
    let own = stream.receive[&(9,7)].own;
    assert_eq!(stream.relay(Envelope::Cancel(api::EnvelopeCancel { route:9,call:2 }),0,&mut out),Some(Envelope::Cancel(api::EnvelopeCancel { route:9,call:own })));
    assert_eq!(out.envelopes,vec![Envelope::Result(api::EnvelopeResult { route:9,call:2,outcome:Outcome::Error("cancelled".into()) })]);
    assert!(stream.heard(9,&rootnote(&old),0,&mut out),"retired file roots cannot become a listing after object reuse");
    let future = State::new(22,include_bytes!("../../../README.md"));
    assert!(!stream.heard(9,&rootnote(&future),0,&mut out),"a newer listing root belongs to its own receiver");
    stream.end();std::fs::remove_dir_all(root).unwrap();
}

/// A lost prefix must still be admitted after later chunks fill the bounded spare buffer.
#[test]
fn a_full_disk_replica_spare_buffer_accepts_its_missing_prefix() {
    let root = root("missing-prefix");
    let bytes = include_bytes!("../../../Cargo.toml").repeat(128);
    let state = State::new(1,&bytes);
    let mut cache = Cache::open(&root.join("cache"),0,std::sync::Arc::new(super::super::source::Native::default())).unwrap();
    let super::super::cache::Open::Pending(writer) = cache.begin(super::super::APP,Spec { digest: None, host:"source".into(),path:"/file".into(),revision:state.root().to_vec(),length:bytes.len() as u64 }).unwrap() else { unreachable!() };
    let mut replica = Replica::from(Cached::open(writer.file().unwrap()).unwrap());
    replica.apply(state.announce(7));
    for index in 1..state.len() {
        replica.apply(Notify::Chunk(api::StateChunk { object:7,index:index as u64,data:state.chunk(index).unwrap().to_vec() }));
    }
    for _ in 0..state.len() {
        if replica.complete() { break }
        replica.apply(state.announce(7));
        let request = replica.reply(7).unwrap();
        let pieces = match state.answer(&request) {
            filestates::state::Answer::Reply(piece) => vec![piece],
            filestates::state::Answer::Stream(runs) => state.push(7,&runs),
        };
        for piece in pieces { replica.apply(piece); }
    }
    let actual = replica.state().map(|s|(s.root(),s.len()));
    drop(replica);drop(writer);drop(cache);
    std::fs::remove_dir_all(root).unwrap();
    assert_eq!(actual,Some((state.root(),state.len())));
}

/// The metadata result is the file's first root. If its ack is lost, the same leased version is queued again through
/// the paced producer; the ack stops both resends and unread chunks, without a receiver timer.
#[cfg(feature = "local")]
#[test]
fn a_disk_sources_metadata_root_waits_for_its_ack() {
    if isolation::isolated() { return; }
    use crate::parts::{Part, helper::Helper};
    use std::os::unix::fs::MetadataExt;
    let root = root("ack");
    let path = root.join("source");
    std::fs::write(&path, include_bytes!("../../../Cargo.toml")).unwrap();
    let metadata = std::fs::metadata(&path).unwrap();
    let revision = api::FilesRevision {
        kind: api::FilesKind::FILE, size: metadata.len(), device: metadata.dev(), inode: metadata.ino(),
        modified_ns: metadata.mtime() * 1_000_000_000 + metadata.mtime_nsec(),
        changed_ns: metadata.ctime() * 1_000_000_000 + metadata.ctime_nsec(),
    };
    let helper = Helper::fixture(false);
    let mut files = super::super::Files::new(helper, &root.join("cache")).unwrap();
    let mut out = Out::default();
    files.stream.start(1, 7, 20, &mut out);
    files.stream.source(1, api::FilesReadParams { object: 7, path: path.into_os_string().into_encoded_bytes(), ..Default::default() }, revision);
    wait(&mut files.stream, &mut out);
    let [Envelope::Result(result)] = &out.envelopes[..] else { panic!("the metadata result") };
    let Outcome::Ok(bytes) = &result.outcome else { panic!("source opens") };
    let info = commands::FilesRead::read_result(bytes).unwrap();
    assert_eq!(files.deadline(0), Some(1_000));
    out.envelopes.clear();
    files.step(1_000, &[], &mut out).unwrap(); // No budget: queue the resend, never read a chunk.
    assert_eq!(files.stream.send[&7].header, info.root.clone().map(Notify::Root));
    let mut replica = Replica::default();
    replica.apply(Notify::Root(info.root.unwrap()));
    for index in 0..files.stream.send[&7].disk.as_ref().unwrap().len() { replica.apply(files.stream.send[&7].disk.as_ref().unwrap().chunk(7, index).unwrap().unwrap()); }
    let Command::Have(have) = replica.reply(7).unwrap() else { panic!("completion is the ack") };
    files.call(2, commands::FilesHave::ID, &have.encoded(), 1_000, &mut out);
    assert_eq!(files.deadline(1_000), None);
    assert_eq!((files.stream.send[&7].runs.clone(), files.stream.send[&7].header.clone()), (vec![], None));
    assert_eq!(out.envelopes, vec![Envelope::Result(api::EnvelopeResult { route: 0, call: 2, outcome: Outcome::Ok(vec![]) })]);
    files.end(1_000);
    drop(files);
    std::fs::remove_dir_all(root).unwrap();
}

/// A changed source's Gone may be lost too; its exact release ends retries without any receiver timer.
#[test]
fn a_lost_gone_waits_for_the_exact_source_release() {
    let root = root("gone-ack");
    let path = root.join("source");
    let bytes = include_bytes!("../../../Cargo.toml");
    std::fs::write(&path,bytes).unwrap();
    let mut disk = Disk::default();
    disk.send(std::fs::File::open(&path).unwrap(),filestates::state::Recovery::Ask).unwrap();
    let count = disk.len();
    let mut sender = Send { lease:20,path:path.as_os_str().as_encoded_bytes().to_vec(),disk:Some(disk),resend:Resend::default(),runs:vec![(0,count as u64)],at:0,header:None,active:false };
    sender.resend.sent(&sender.announce(7),0);
    let mut stream = Stream::new(&root.join("cache"),std::sync::Arc::new(super::super::source::Native::default())).unwrap();
    stream.send.insert(7,sender);
    use std::os::unix::fs::FileExt;
    std::fs::OpenOptions::new().write(true).open(&path).unwrap().write_all_at(&[bytes[0]^1],0).unwrap();
    let first = stream.next(7,0); // Lost before the parent sees it.
    let deadline = stream.deadline(0);
    let mut out = Out::default();
    stream.step(1_000,&mut out).unwrap(); // No allowance: queue only, never read the changed source again.
    let again = stream.send.get(&7).and_then(|s|s.header.clone());
    stream.release(&api::FilesReleaseParams { path:path.into_os_string().into_encoded_bytes(),lease:Some(20) },0,2,&mut out);
    let ended = stream.deadline(1_000);
    stream.end();drop(stream);
    std::fs::remove_dir_all(root).unwrap();
    let gone = Notify::Gone(api::StateGone { object:7,version:21 });
    assert_eq!((first,deadline,again,ended,out.envelopes),(Some(gone.clone()),Some(1_000),Some(gone),None,vec![Envelope::Result(api::EnvelopeResult { route:0,call:2,outcome:Outcome::Ok(vec![]) })]));
}

#[test]
fn file_chunks_use_the_udp_payload_allowance() {
    struct Sending(Stream);
    impl crate::parts::Part for Sending {
        fn id(&self) -> u16 { PART }
        fn call(&mut self, _: u64, _: u16, _: &[u8], _: u64, _: &mut Out) { unreachable!() }
        fn step(&mut self, now: u64, _: &[(bool, bool)], out: &mut Out) -> io::Result<()> { self.0.step(now, out) }
    }
    let root = root("udp-admission");
    let path = root.join("payload");
    let bytes: Vec<u8> = (0..8192).map(|i| (i % 251) as u8).collect();
    std::fs::write(&path, &bytes).unwrap();
    let mut disk = Disk::default();
    disk.range(std::fs::File::open(&path).unwrap(), 0, bytes.len() as u64, Recovery::Ask).unwrap();
    let mut stream = Stream::new(&root.join("cache"),std::sync::Arc::new(super::super::source::Native::default())).unwrap();
    stream.send.insert(1, Send { lease: 1, path: Vec::new(), disk: Some(disk), resend: Resend::default(),
        runs: vec![(0, 1)], at: 0, header: None, active: true });
    stream.ready.push_back(1);
    let way = crate::udp::way::Way::udp(crate::udp::key::Key([0x51; 16]), ssp::transport::Role::Client, crate::udp::conn::VIEWER, Some(1)).unwrap();
    let lanes = crate::udp::Lanes::new(way, true);
    let mut reactor = crate::surface::Reactor::new(vec![Box::new(Sending(stream))], crate::surface::Peer::Udp);
    assert_eq!(reactor.descriptors(), []);
    let actual = reactor.step(0, Vec::new(), &[], |class| lanes.budget(0, class)).unwrap();
    let [api::Envelope::Notify(envelope)] = &actual[..] else { panic!("one chunk is admitted"); };
    let Some(api::Notify::Files(notify::Files::Chunk(chunk))) = api::Notify::read(envelope.part, envelope.notify, &envelope.data) else { panic!("file chunk"); };
    assert_eq!((chunk.object, chunk.index), (1, 0));
    assert!(!chunk.data.is_empty());
    assert_eq!(chunk.data, bytes[..chunk.data.len()]);
    let mut encoded = Vec::new(); messages::wire::sized(&mut encoded, |out| actual[0].write(out));
    assert!(encoded.len() <= lanes.budget(0, crate::surface::Class::Files));
    reactor.end(0);
    drop(reactor);
    std::fs::remove_dir_all(root).unwrap();
}

/// A peer that predates windows ignores their appended params. Its ordinary full reads remain usable, but a
/// requested window or guard must never succeed with a whole file or with absent/different revision metadata.
#[test]
fn host_results_obey_the_requested_window_and_revision() {
    let bytes: &[u8] = b"file content";
    let revision = api::FilesRevision { kind:api::FilesKind::FILE,size:bytes.len() as u64,..Default::default() };
    let guard = api::FilesReadParams { revision:Some(revision.clone()),..Default::default() };
    let window = api::FilesReadParams { offset:1,length:Some(2),..guard.clone() };
    let cases = [
        (api::FilesReadParams::default(),None,bytes,true),
        (api::FilesReadParams { offset:1,..Default::default() },None,bytes,false),
        (api::FilesReadParams { length:Some(2),..Default::default() },None,bytes,false),
        (guard.clone(),None,bytes,false),
        (guard.clone(),Some(api::FilesRevision { inode:1,..revision.clone() }),bytes,false),
        (window.clone(),Some(revision.clone()),bytes,false),
        (window,Some(revision.clone()),&bytes[1..3],true),
        (api::FilesReadParams { offset:50,length:Some(0),..guard },Some(revision.clone()),&bytes[..0],true),
        (api::FilesReadParams::default(),Some(revision),bytes,true),
    ];
    for (index,(params,revision,bytes,valid)) in cases.into_iter().enumerate() {
        let root = root(&format!("window-contract-{index}"));
        let mut stream = Stream::new(&root.join("cache"),std::sync::Arc::new(super::super::source::Native::default())).unwrap();
        let mut out = Out::default();
        let params = api::FilesReadParams { object:7,path:b"/remote/source".to_vec(),..params };
        assert_eq!(stream.relay(Envelope::Call(api::EnvelopeCall { route:9,call:1,part:PART,command:commands::FilesRead::ID,params:params.encoded() }),0,&mut out),None);
        let Notify::Root(state) = State::new(20,bytes).announce(7) else { unreachable!() };
        let info = api::FilesReadResult { path:b"/remote/cache/file".to_vec(),lease:Some(20),size:bytes.len() as u64,root:Some(state),revision,digest:None };
        let mut encoded = Vec::new();commands::FilesRead::write_result(&info,&mut encoded);
        let own = stream.receive[&(9,7)].own;
        assert!(stream.heard(9,&Envelope::Result(api::EnvelopeResult { route:9,call:own,outcome:Outcome::Ok(encoded) }),0,&mut out));
        let expected = if valid { Vec::new() } else { vec![Envelope::Result(api::EnvelopeResult { route:9,call:1,outcome:Outcome::Error("helper file result lacks a valid state".into()) })] };
        assert_eq!((out.envelopes,stream.receive.contains_key(&(9,7)),stream.queue.len()),(expected,valid,usize::from(valid)),"case {index}");
        stream.end();std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn gone_discards_downloads_without_a_contiguous_prefix() {
    for (index, early) in [(0, false), (2, false), (2, true)] {
        let root = root(&format!("gone-prefix-{index}-{early}"));
        let cache = root.join("cache");
        let state = State::new(20, &vec![1; CHUNK * 4]);
        let mut stream = Stream::new(&cache, std::sync::Arc::new(super::super::source::Native::default())).unwrap();
        let mut out = Out::default();
        stream.relay(read(1), 0, &mut out);
        answer(&mut stream, &state, &mut out);
        if !early { wait(&mut stream, &mut out); }
        for piece in [
            Notify::Chunk(api::StateChunk { object: 7, index, data: vec![1; CHUNK] }),
            Notify::Gone(api::StateGone { object: 7, version: 21 }),
        ] {
            let note = api::Notify::Files(filestates::carry(piece));
            let (part, notify) = note.id();
            assert!(stream.heard(9, &Envelope::Notify(api::EnvelopeNotify { route: 9, part, notify, data: note.encoded() }), 0, &mut out));
        }
        if early { wait(&mut stream, &mut out); }
        assert!(!stream.receive.contains_key(&(9, 7)));
        if index != 0 {
            if stream.busy.is_none() { stream.step(0, &mut out).unwrap(); }
            let (fd, write) = stream.descriptor().unwrap();
            crate::io::wait(&[(fd.host().unwrap(), write)], None);
            stream.step(0, &mut out).unwrap();
        }
        let downloads = std::fs::read_dir(cache).unwrap().flatten()
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "download")).count();
        assert_eq!(downloads, usize::from(index == 0));
        stream.end();
        std::fs::remove_dir_all(root).unwrap();
    }
}
