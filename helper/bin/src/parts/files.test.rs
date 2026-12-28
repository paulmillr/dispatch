use super::*;
use messages::api::{Envelope, EnvelopeCall};
use std::io::{Read, Write};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::net::UnixStream;
use std::path::Path;

#[path = "files/stream.test.rs"]
mod streams;

#[path = "files/operations.test.rs"]
mod operations;

#[path = "files/packs.test.rs"]
mod packs;

/// A directory's listing as std reads it, what the old helper's files.list gives: names in bytewise order, symlinks
/// not followed, a directory's size 0, modification times in nanoseconds since the epoch.
fn expected(object: u32, top: &Path, below: &[Vec<u8>]) -> api::FilesListingUpdate {
    let directory = below.iter().fold(top.to_path_buf(), |path, name| path.join(std::str::from_utf8(name).unwrap()));
    let mut entries: Vec<api::FilesEntry> = std::fs::read_dir(&directory).unwrap().map(|entry| {
        let (entry, kinds) = (entry.unwrap(), [api::FilesKind::FILE, api::FilesKind::DIRECTORY, api::FilesKind::SYMLINK, api::FilesKind::OTHER]);
        let metadata = std::fs::symlink_metadata(entry.path()).unwrap();
        let kind = kinds[[metadata.is_file(), metadata.is_dir(), metadata.is_symlink(), true].iter().position(|is| *is).unwrap()];
        let modified = metadata.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as i64;
        use std::os::unix::fs::MetadataExt;
        let target = metadata.is_symlink().then(||std::fs::metadata(entry.path()).ok().map(|m|if m.is_file() { api::FilesKind::FILE } else if m.is_dir() { api::FilesKind::DIRECTORY } else { api::FilesKind::OTHER })).flatten();
        let identity = Some(api::FilesIdentity { device:metadata.dev(),inode:metadata.ino() });
        api::FilesEntry { name: entry.file_name().into_encoded_bytes(), kind, size: if metadata.is_dir() { 0 } else { metadata.len() }, modified, target, identity }
    }).collect();
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::metadata(directory).unwrap();
    let identity = Some(api::FilesIdentity { device:metadata.dev(), inode:metadata.ino() });
    api::FilesListingUpdate { object, below: below.to_vec(), listing: api::FilesListing { entries, identity }, truncated: false }
}

/// Every directory at and below `top`, as the names below it.
fn directories(top: &Path, below: Vec<Vec<u8>>) -> Vec<Vec<Vec<u8>>> {
    let update = expected(0, top, &below);
    let inner = update.listing.entries.iter().filter(|e| e.kind == api::FilesKind::DIRECTORY);
    let inner: Vec<Vec<Vec<u8>>> = inner.flat_map(|e| directories(top, [below.as_slice(), std::slice::from_ref(&e.name)].concat())).collect();
    std::iter::once(below).chain(inner).collect()
}

/// A directory of this run's own (the system's temporary directory, as the other parts' tests), emptied.
fn scratch(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("dispatch-helper-{}-files-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

/// A live link is joined even when an assertion unwinds, so its capture closes before the test process exits.
struct Serving {
    stop: UnixStream,
    task: Option<std::thread::JoinHandle<std::io::Result<()>>>,
}

impl Serving {
    fn close(&mut self) -> std::thread::Result<std::io::Result<()>> {
        let _ = self.stop.shutdown(std::net::Shutdown::Both);
        self.task.take().map_or(Ok(Ok(())), |task| task.join())
    }
}

impl Drop for Serving {
    fn drop(&mut self) { let _ = self.close(); }
}

fn serving(peer: crate::surface::Peer) -> (UnixStream, Serving) {
    let (app, helper) = UnixStream::pair().unwrap();
    app.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
    let stop = app.try_clone().unwrap();
    let input = std::fs::File::from(std::os::fd::OwnedFd::from(helper.try_clone().unwrap()));
    let output = std::fs::File::from(std::os::fd::OwnedFd::from(helper));
    let task = Some(std::thread::spawn(move || crate::surface::local(input, output, crate::ssh::Provider::default(), peer)));
    (app, Serving { stop, task })
}

/// Whole reads (from offset 0, all of it) of the helper's own small fixture files, one of them again at the same
/// revision, each given to the part as the answer to its first window: it sends the read's progress (one chunk of one;
/// none for a file at a revision it holds a copy of already) and answers with the cached copy's path, whose bytes are
/// the file's, whole. (The old corpus' recorded files.read answers went with the old protocol's captures, 38c869ac.)
#[test]
fn whole_reads_fill_the_cache() {
    if isolation::isolated() { return; }
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let answers: Vec<_> = ["order/PROVENANCE.md", "order/topology.json", "order/PROVENANCE.md"].iter().map(|name| {
        let path = fixtures.join(name);
        (path.clone(), std::fs::read(&path).unwrap(), native::revision(std::fs::metadata(&path).unwrap()).unwrap())
    }).collect();
    assert!(answers.iter().all(|(_, bytes, _)| (bytes.len() as u64) <= WINDOW), "whole reads of small files");
    let root = scratch("whole");
    let mut files = Files::new(Helper::fixture(false), &root.join("cache")).unwrap();
    let mut held = std::collections::BTreeSet::new();
    for (call, (path, bytes, revision)) in (1..).zip(answers) {
        let mut out = Out::default();
        let count = if held.insert((path.clone(), revision.encoded())) { bytes.len().div_ceil(filestates::state::CHUNK) as u64 } else { 0 };
        files.fill(Reading { call, object: 7, path, bytes:bytes.clone(), writer: None, hash: Vec::new(), next: 0, offset:0,length:None,revision:None }, Ok(revision), 0, &mut out);
        let Some(api::Envelope::Result(result)) = out.envelopes.last() else { panic!("{:?}", out.envelopes) };
        let Outcome::Ok(data) = &result.outcome else { panic!("{:?}", result.outcome) };
        let copy = std::path::PathBuf::from(std::ffi::OsString::from_vec(commands::FilesRead::read_result(data).unwrap().path));
        let progress: Vec<api::Envelope> = (count > 0).then(|| count).into_iter().map(|chunks| {
            let note = api::Notify::Files(notify::Files::Progress(api::FilesProgress { object: 7, held: chunks, count }));
            let (part, id) = note.id();
            api::Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify: id, data: note.encoded() })
        }).collect();
        assert_eq!((&out.envelopes[..out.envelopes.len() - 1], result.call, std::fs::read(&copy).unwrap()), (progress.as_slice(), call, bytes));
    }
    files.end(0);
    let _ = std::fs::remove_dir_all(&root);
}

/// A process being started holds a copy of every descriptor until it runs its program (git, a shell: any thread may
/// start one). A writer dropped meanwhile leaves the entry free at once: the next read of it begins, where a lock only
/// closing would end found the entry in use until the child ran its program.
#[test]
fn a_dropped_writer_frees_its_entry_while_a_child_starts() {
    use std::io::{Read, Write};
    use std::os::unix::process::CommandExt;
    let root = scratch("inherited");
    let mut cache = Cache::open(&root.join("cache"), 0, std::sync::Arc::new(source::Native::default())).unwrap();
    let spec = Spec { digest: None, host: String::new(), path: "/a".into(), revision: vec![1], length: 1 };
    let Open::Pending(writer) = cache.begin(APP, spec.clone()).unwrap() else { panic!("a new entry is pending") };
    let ((mut forked, mut told), (mut go, mut wait)) = (UnixStream::pair().unwrap(), UnixStream::pair().unwrap());
    let mut child = std::process::Command::new("true");
    // SAFETY: between fork and exec the child only writes and reads its two sockets.
    unsafe { child.pre_exec(move || { told.write_all(&[1])?; wait.read_exact(&mut [0]) }) };
    let started = std::thread::spawn(move || child.spawn().and_then(|mut child| child.wait()));
    forked.read_exact(&mut [0]).unwrap();
    drop(writer);
    let again = cache.begin(APP, spec).map(|open| matches!(open, Open::Pending(_))).map_err(|e| e.kind());
    go.write_all(&[1]).unwrap();
    assert!(started.join().unwrap().unwrap().success());
    assert_eq!(again, Ok(true));
    let _ = std::fs::remove_dir_all(&root);
}

/// The app's link to this helper (surface.rs `local`, every part `all` registers), on the helper's own fixtures: a
/// directory opened deep sends each directory's listing whole, as std reads it, and the open's result; opened again
/// unchanged, only the result; a file read comes with its progress, chunk by chunk, and the cached copy's path, whose
/// bytes are the file's; released, the copy goes.
#[test]
fn a_directory_opened_and_a_file_read_on_the_link() {
    if isolation::isolated() { return; }
    let (mut app, mut server) = serving(crate::surface::Peer::App);
    #[cfg(feature = "capture")]
    let tape = Tape::new();
    let send = |app: &mut UnixStream, call: u64, command: u16, params: Vec<u8>| {
        let mut bytes = Vec::new();
        messages::wire::sized(&mut bytes, |out| Envelope::Call(EnvelopeCall { route: 0, call, part: PART, command, params }).write(out));
        app.write_all(&bytes).unwrap();
        #[cfg(feature = "capture")]
        if let Some(writer) = tape.writer.borrow_mut().as_mut() { writer.frames("link", tape.clock(), true, &bytes).unwrap(); }
    };
    // Reads until `done` holds; every files notification and result so far.
    type Done<'a> = &'a dyn Fn(&[api::Notify], &BTreeMap<u64, Outcome>) -> bool;
    let (mut buffer, mut notes, mut results) = (Vec::new(), Vec::<api::Notify>::new(), BTreeMap::<u64, Outcome>::new());
    let mut until = |app: &mut UnixStream, done: Done<'_>| {
        let mut chunk = vec![0; 1 << 16];
        for _ in 0.. {
            if done(&notes, &results) { return (notes.clone(), results.clone()) }
            // A signal (a child that ended) interrupts the read: read again.
            let n = match app.read(&mut chunk) {
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                n => n.expect("the helper answers within 30 s"),
            };
            assert!(n > 0, "the link ended");
            buffer.extend(&chunk[..n]);
            #[cfg(feature = "capture")]
            let envelopes = tape.take(&mut buffer);
            #[cfg(not(feature = "capture"))]
            let envelopes = crate::surface::envelopes(&mut buffer).unwrap();
            for envelope in envelopes {
                match envelope {
                    Envelope::Notify(n) if n.part == PART => notes.push(api::Notify::read(n.part, n.notify, &n.data).unwrap()),
                    Envelope::Result(r) => drop(results.insert(r.call, r.outcome)),
                    _ => {}
                }
            }
        }
        unreachable!()
    };
    let top = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let open = |deep| api::FilesOpenParams { object: 1, path: top.as_os_str().as_encoded_bytes().to_vec(), deep }.encoded();
    let listings = |notes: &[api::Notify]| notes.iter().filter_map(|n| match n { api::Notify::Files(notify::Files::Listing(l)) => Some(l.clone()), _ => None }).collect::<Vec<_>>();
    send(&mut app, 1, commands::FilesOpen::ID, open(true));
    let all = directories(&top, Vec::new());
    let mut got = listings(&until(&mut app, &|notes, results| results.contains_key(&1) && listings(notes).len() >= all.len()).0);
    got.sort_by(|a, b| a.below.cmp(&b.below));
    assert_eq!(got, all.iter().map(|below| expected(1, &top, below)).collect::<Vec<_>>());
    send(&mut app, 2, commands::FilesOpen::ID, open(false));
    let (notes, done) = until(&mut app, &|_, results| results.contains_key(&2));
    assert_eq!((listings(&notes).len(), &done[&1], &done[&2]), (all.len(), &Outcome::Ok(Vec::new()), &Outcome::Ok(Vec::new())));
    let file = top.join("order/PROVENANCE.md");
    send(&mut app, 3, commands::FilesRead::ID, api::FilesReadParams { object: 2, path: file.as_os_str().as_encoded_bytes().to_vec(), ..Default::default() }.encoded());
    let (notes, done) = until(&mut app, &|_, results| results.contains_key(&3));
    let bytes = std::fs::read(&file).unwrap();
    let count = bytes.len().div_ceil(filestates::state::CHUNK) as u64;
    let progress: Vec<api::FilesProgress> = notes.iter().filter_map(|n| match n { api::Notify::Files(notify::Files::Progress(p)) => Some(p.clone()), _ => None }).collect();
    let Outcome::Ok(result) = &done[&3] else { panic!("{:?}", done[&3]) };
    let cached = commands::FilesRead::read_result(result).unwrap().path;
    let copy = std::path::PathBuf::from(std::ffi::OsString::from_vec(cached.clone()));
    assert_eq!((progress, std::fs::read(&copy).unwrap()), ((1..=count).filter(|held| held % (WINDOW / filestates::state::CHUNK as u64) == 0 || *held == count).map(|held| api::FilesProgress { object: 2, held, count }).collect(), bytes));
    send(&mut app, 4, commands::FilesRead::ID, api::FilesReadParams { object: 3, path: file.as_os_str().as_encoded_bytes().to_vec(), ..Default::default() }.encoded());
    let (_, done) = until(&mut app, &|_, results| results.contains_key(&4));
    assert_eq!(&done[&4], &done[&3]);
    send(&mut app, 5, commands::FilesRelease::ID, api::FilesReleaseParams { path: cached.clone(), ..Default::default() }.encoded());
    let (_, done) = until(&mut app, &|_, results| results.contains_key(&5));
    assert_eq!((&done[&5], copy.exists()), (&Outcome::Ok(Vec::new()), true));
    send(&mut app, 6, commands::FilesRelease::ID, api::FilesReleaseParams { path: cached, ..Default::default() }.encoded());
    let (_, done) = until(&mut app, &|_, results| results.contains_key(&6));
    assert_eq!((&done[&6], copy.exists()), (&Outcome::Ok(Vec::new()), false));
    drop(app);
    server.close().unwrap().unwrap();
}


/// An open tree stays current on native events: new subdirectories, renames and removals.
#[test]
fn watched_listings_follow_changes_until_close() {
    if isolation::isolated() { return; }
    follow("watch", 1..4);
}

/// An open tree stays current on a write to a file it lists.
#[test]
fn watched_listings_follow_an_existing_files_write() {
    if isolation::isolated() { return; }
    follow("write", 0..1);
}

/// A tree opened shallow, then deep, followed through `changes` (0: a file it lists written, 1: a deep directory made,
/// 2: an entry renamed and one removed, 3: a directory removed), then closed.
fn follow(name: &str, changes: std::ops::Range<usize>) {
    let top = scratch(name);
    let bytes = include_bytes!("../../Cargo.toml");
    for index in 0..145 {
        let path = top.join(format!("entry-{index}"));
        if index % 2 == 0 { std::fs::write(path,bytes).unwrap(); }
        else { std::fs::create_dir(&path).unwrap();std::fs::write(path.join("leaf"),bytes).unwrap(); }
    }
    std::fs::create_dir(top.join("sub")).unwrap();
    std::fs::write(top.join("sub/leaf"),bytes).unwrap();
    let (mut app,mut server) = serving(Peer::App);
    #[cfg(feature = "capture")]
    let tape = Tape::named("watcher.rpl.zst");
    let send = |app: &mut UnixStream,call,command,params| {
        let mut bytes = Vec::new();
        messages::wire::sized(&mut bytes,|out|Envelope::Call(EnvelopeCall { route:0,call,part:PART,command,params }).write(out));
        app.write_all(&bytes).unwrap();
        #[cfg(feature = "capture")]
        if let Some(writer) = tape.writer.borrow_mut().as_mut() { writer.frames("link",tape.clock(),true,&bytes).unwrap(); }
    };
    let (mut buffer,mut held,mut results) = (Vec::new(),BTreeMap::<Vec<Vec<u8>>,api::FilesListingUpdate>::new(),BTreeMap::new());
    let mut until = |app: &mut UnixStream,expected: Vec<api::FilesListingUpdate>,call| {
        for _ in 0.. {
            if held.values().cloned().collect::<Vec<_>>() == expected && results.contains_key(&call) { return }
            let mut bytes = [0;65536];
            let count = match app.read(&mut bytes) { Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue, result => result.expect("the native event wakes the listing") };
            assert!(count > 0,"the helper ended");
            buffer.extend_from_slice(&bytes[..count]);
            #[cfg(feature = "capture")]
            let envelopes = tape.take(&mut buffer);
            #[cfg(not(feature = "capture"))]
            let envelopes = crate::surface::envelopes(&mut buffer).unwrap();
            for envelope in envelopes {
                match envelope {
                    Envelope::Result(result) => { assert_eq!(result.outcome,Outcome::Ok(Vec::new()));results.insert(result.call,result.outcome); }
                    Envelope::Notify(note) if note.part == PART => {
                        let Some(api::Notify::Files(notify::Files::Listing(update))) = api::Notify::read(note.part,note.notify,&note.data) else { continue };
                        assert_eq!(update.object,7);
                        let directories = update.listing.entries.iter().filter(|e|e.kind == api::FilesKind::DIRECTORY).map(|e|e.name.clone()).collect::<Vec<_>>();
                        held.retain(|path,_|!path.starts_with(&update.below) || path.len() <= update.below.len() || directories.contains(&path[update.below.len()]));
                        held.insert(update.below.clone(),update);
                    }
                    _ => {},
                }
            }
        }
    };
    let tree = || directories(&top,Vec::new()).iter().map(|below|expected(7,&top,below)).collect::<Vec<_>>();
    send(&mut app,1,commands::FilesOpen::ID,api::FilesOpenParams { object:7,path:top.as_os_str().as_encoded_bytes().to_vec(),deep:false }.encoded());
    until(&mut app,vec![expected(7,&top,&[])],1);
    std::fs::create_dir(top.join("sub/new")).unwrap();
    std::fs::write(top.join("sub/new/leaf"),bytes).unwrap();
    until(&mut app,vec![expected(7,&top,&[])],1);
    send(&mut app,2,commands::FilesOpen::ID,api::FilesOpenParams { object:7,path:top.as_os_str().as_encoded_bytes().to_vec(),deep:true }.encoded());
    until(&mut app,tree(),2);
    for change in changes {
        match change {
            0 => std::fs::write(top.join("entry-0"),bytes.repeat(2)).unwrap(),
            1 => { std::fs::create_dir_all(top.join("sub/new/deep")).unwrap(); std::fs::write(top.join("sub/new/deep/leaf"),bytes).unwrap(); }
            2 => { std::fs::rename(top.join("entry-1"),top.join("renamed")).unwrap(); std::fs::remove_file(top.join("sub/leaf")).unwrap(); }
            _ => std::fs::remove_dir_all(top.join("sub/new")).unwrap(),
        }
        until(&mut app,tree(),2);
    }
    send(&mut app,3,commands::FilesClose::ID,api::FilesCloseParams { object:7 }.encoded());
    until(&mut app,tree(),3);
    drop(app);server.close().unwrap().unwrap();
    std::fs::remove_dir_all(top).unwrap();
}

/// The registered files part on a UDP peer sends a deep open as Ask state pieces, each fitting a datagram. A parent
/// helper rebuilds them through heard, on the host route, and gives the app each directory's whole listing once.
#[test]
#[cfg(feature = "capture")]
fn udp_listings_on_the_link() {
    if isolation::isolated() { return; }
    use filestates::state::Replica;
    let (mut app, mut server) = serving(crate::surface::Peer::Udp);
    let tape = Tape::new();
    let root = scratch("udp");
    let shared = Helper::fixture(false);
    let mut parent = Files::new(shared.clone(), &root.join("cache")).unwrap();
    let top = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let object = 17;
    let params = api::FilesOpenParams { object, path: top.as_os_str().as_encoded_bytes().to_vec(), deep: true }.encoded();
    let open = Envelope::Call(EnvelopeCall { route: 9, call: 1, part: PART, command: commands::FilesOpen::ID, params: params.clone() });
    assert_eq!(parent.relay(open.clone(), 0, &mut Out::default()), Some(open));
    let send = |app: &mut UnixStream, call, part, command, params| {
        let mut wire = Vec::new();
        messages::wire::sized(&mut wire, |w| Envelope::Call(EnvelopeCall { route: 0, call, part, command, params }).write(w));
        app.write_all(&wire).unwrap();
        if let Some(writer) = tape.writer.borrow_mut().as_mut() { writer.frames("link", tape.clock(), true, &wire).unwrap(); }
    };
    let grant = api::PermissionGrant { capabilities: vec!["file.text".into()] };
    send(&mut app, 0, commands::PermissionSet::PART, commands::PermissionSet::ID, grant.encoded());
    let expected: Vec<_> = directories(&top, Vec::new()).iter().map(|below| expected(object, &top, below)).collect();
    let (mut buffer, mut listed, mut complete, mut answered, mut pieces) = (Vec::new(), BTreeMap::new(), Replica::default(), false, Vec::new());
    let mut bytes = vec![0; 1 << 16];
    for _ in 0.. {
        if answered && complete.state().is_some_and(|s| api::FilesListings::decode(&s.bytes()).unwrap().listings == expected) { break }
        let n = match app.read(&mut bytes) { Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue, n => n.unwrap() };
        assert!(n > 0, "server ended: {:?}", server.close());
        buffer.extend_from_slice(&bytes[..n]);
        for envelope in tape.take(&mut buffer) {
            match envelope {
                Envelope::Result(r) if r.call == 0 => {
                    assert_eq!(r.outcome, Outcome::Ok(grant.encoded()));
                    send(&mut app, 1, PART, commands::FilesOpen::ID, params.clone());
                }
                Envelope::Result(r) if r.call == 1 => { assert_eq!(r.outcome, Outcome::Ok(Vec::new())); answered = true; }
                Envelope::Notify(n) if n.part == PART => {
                    let note = api::Notify::read(n.part, n.notify, &n.data).unwrap();
                    let api::Notify::Files(note) = note else { unreachable!() };
                    let piece = filestates::carried(note).expect("UDP carries only files state pieces");
                    let mut wire = Vec::new();
                    messages::wire::sized(&mut wire, |w| Envelope::Notify(n.clone()).write(w));
                    assert!(wire.len() + 28 <= filestates::state::DATAGRAM);
                    complete.apply(piece);
                    let routed = Envelope::Notify(api::EnvelopeNotify { route: 9, ..n });
                    pieces.push(routed.clone());
                    for envelope in parent.heard(9, routed, 0, &mut Out::default()) {
                        let Envelope::Notify(n) = envelope else { panic!("a rebuilt listing is a notify") };
                        let Some(api::Notify::Files(notify::Files::Listing(update))) = api::Notify::read(n.part, n.notify, &n.data) else { panic!("a whole listing") };
                        assert_eq!(n.route, 9);
                        assert!(listed.insert(update.below.clone(), update).is_none(), "unchanged directories are not sent again");
                    }
                }
                _ => {}
            }
        }
    }
    assert_eq!(listed.into_values().collect::<Vec<_>>(), expected);
    assert!(parent.heard(9, pieces.last().unwrap().clone(), 0, &mut Out::default()).is_empty(), "late duplicate chunk");
    // A fresh parent that missed the complete push asks through the part's own command on the registered surface.
    let state = complete.state().unwrap().clone();
    let mut fresh = Replica::default();
    let filestates::state::Command::Have(have) = fresh.have(object) else { unreachable!() };
    send(&mut app, 2, PART, commands::FilesHave::ID, have.encoded());
    answered = false;
    let mut own = crate::relay::RESERVED;
    for _ in 0.. {
        if answered && fresh.state() == Some(&state) { break }
        let n = match app.read(&mut bytes) { Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue, n => n.unwrap() };
        assert!(n > 0, "server ended: {:?}", server.close());
        buffer.extend_from_slice(&bytes[..n]);
        for envelope in tape.take(&mut buffer) {
            match envelope {
                Envelope::Result(r) if r.call == 2 => { assert_eq!(r.outcome, Outcome::Ok(Vec::new())); answered = true; }
                Envelope::Notify(n) if n.part == PART => {
                    let Some(api::Notify::Files(note)) = api::Notify::read(n.part, n.notify, &n.data) else { unreachable!() };
                    fresh.apply(filestates::carried(note).unwrap());
                    assert!(parent.heard(9, Envelope::Notify(api::EnvelopeNotify { route: 9, ..n }), 0, &mut Out::default()).is_empty());
                }
                _ => {}
            }
        }
        if let Some(request) = fresh.reply(object) {
            let request = api::Command::Files(filestates::request(request));
            send(&mut app, own, PART, request.id().1, request.encoded());
            own += 1;
        }
    }
    let get = api::StateGetHashesParams { object, root: state.root().to_vec(), level: 1, index: 0 };
    send(&mut app, 3, PART, commands::FilesGetHashes::ID, get.encoded());
    let mut hashes = None;
    answered = false;
    for _ in 0.. {
        if answered && hashes.is_some() { break }
        let n = match app.read(&mut bytes) { Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue, n => n.unwrap() };
        assert!(n > 0, "server ended: {:?}", server.close());
        buffer.extend_from_slice(&bytes[..n]);
        for envelope in tape.take(&mut buffer) {
            match envelope {
                Envelope::Result(r) if r.call == 3 => { assert_eq!(r.outcome, Outcome::Ok(Vec::new())); answered = true; }
                Envelope::Notify(n) if n.part == PART => {
                    let Some(api::Notify::Files(notify::Files::Hashes(value))) = api::Notify::read(n.part, n.notify, &n.data) else { panic!("hash reply") };
                    hashes = Some(value);
                }
                _ => {}
            }
        }
    }
    assert_eq!(hashes, Some(api::StateHashes { object, level: 1, index: 0, hashes: state.chunks().take(128).flat_map(filestates::state::hash::leaf).collect() }));
    // Replies follow arrivals; closing drops replies still in flight, without a receiver timer.
    let probe = *parent.probes.keys().next().expect("arrivals sent recovery replies");
    assert_eq!(parent.deadline(1_000), None);
    parent.relay(Envelope::Call(EnvelopeCall { route: 9, call: 4, part: PART, command: commands::FilesClose::ID, params: api::FilesCloseParams { object }.encoded() }), 1_000, &mut Out::default());
    assert_eq!(parent.heard(9, Envelope::Result(api::EnvelopeResult { route: 9, call: probe.1, outcome: Outcome::Ok(Vec::new()) }), 1_000, &mut Out::default()), Vec::new());
    // An unseen previous-key root and Gone cannot prevent the new key from converging.
    let mut value = api::FilesListings::decode(&state.bytes()).unwrap();
    let key = api::FilesOpenParams { deep: false, ..value.key.clone() };
    parent.relay(Envelope::Call(EnvelopeCall { route: 9, call: 5, part: PART, command: commands::FilesOpen::ID, params: key.encoded() }), 0, &mut Out::default());
    let note = |piece| {
        let note = api::Notify::Files(filestates::carry(piece));
        let (part, notify) = note.id();
        Envelope::Notify(api::EnvelopeNotify { route: 9, part, notify, data: note.encoded() })
    };
    let old = State::new(state.version() + 1, &value.encoded());
    for piece in old.push(object, &vec![(0, old.len() as u64)]) {
        assert!(parent.heard(9, note(piece), 0, &mut Out::default()).is_empty());
    }
    parent.heard(9, note(filestates::state::Notify::Gone(api::StateGone { object, version: state.version() + 2 })), 0, &mut Out::default());
    value.key = key;
    value.listings.retain(|l| l.below.is_empty());
    let next = State::new(state.version() + 3, &value.encoded());
    let got: Vec<_> = next.push(object, &vec![(0, next.len() as u64)]).into_iter().flat_map(|piece| parent.heard(9, note(piece), 0, &mut Out::default())).collect();
    let mut expected = Out::default();
    value.listings.iter().for_each(|l| expected.notify(9, &api::Notify::Files(notify::Files::Listing(l.clone()))));
    assert_eq!(got, expected.envelopes);
    drop(app);
    server.close().unwrap().unwrap();
    parent.end(0);
    drop(parent);
    drop(shared);
    std::fs::remove_dir_all(root).unwrap();
}

/// A directory in an open tree that cannot be watched (no read access) ends its own listing alone: the open is
/// answered, the tree's other listings come, and the part goes on serving.
#[test]
fn an_unwatchable_directory_ends_only_its_listing() {
    if isolation::isolated() { return; }
    use std::os::unix::fs::PermissionsExt;
    let root = scratch("unwatchable");
    let top = root.join("tree");
    for name in ["a", "locked", "z"] { std::fs::create_dir_all(top.join(name)).unwrap(); }
    std::fs::set_permissions(top.join("locked"), std::fs::Permissions::from_mode(0)).unwrap();
    let mut part = Files::new(Helper::fixture(false), &root.join("cache")).unwrap();
    let mut out = Out::default();
    part.call(1, commands::FilesOpen::ID, &api::FilesOpenParams { object: 7, path: top.as_os_str().as_encoded_bytes().to_vec(), deep: true }.encoded(), 0, &mut out);
    let mut failed = Vec::new();
    for _ in 0..1_000 {
        if let Err(error) = part.step(0, &[], &mut out) { failed.push(error.to_string()); break }
        if part.asked.is_empty() && part.opened[&7].answer.is_none() { break }
        let descriptors: Vec<_> = part.descriptors().into_iter().map(|(fd, read, write)| (fd.host().unwrap(), read, write)).collect();
        crate::io::wait_on(&descriptors, Some(100));
    }
    std::fs::set_permissions(top.join("locked"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    let mut listed = Vec::new();
    let mut results = Vec::new();
    for envelope in out.envelopes {
        match envelope {
            Envelope::Notify(n) => if let Some(api::Notify::Files(notify::Files::Listing(l))) = api::Notify::read(n.part, n.notify, &n.data) { listed.push(l.below) },
            Envelope::Result(r) => results.push((r.call, r.outcome)),
            _ => {}
        }
    }
    listed.sort();
    assert_eq!((failed, listed, results), (Vec::<String>::new(), vec![vec![], vec![b"a".to_vec()], vec![b"z".to_vec()]], vec![(1, Outcome::Ok(Vec::new()))]));
}

/// Listings recover lost pieces or a lost whole push from the sender's clock alone. A lost ack repeats only the
/// root; a stream-head have never duplicates chunks, and a complete unchanged receiver stays quiet.
#[test]
fn listing_replies_acknowledge_and_quiet_the_sender() {
    if isolation::isolated() { return; }
    let root = scratch("ack");
    let top = root.join("tree");
    std::fs::create_dir(&top).unwrap();
    for index in 0..64 { std::fs::write(top.join(format!("source-{index:03}")), include_bytes!("../../Cargo.toml")).unwrap(); }
    let key = api::FilesOpenParams { object: 7, path: top.as_os_str().as_encoded_bytes().to_vec(), deep: false };
    let mut sender = Files::new(Helper::fixture(false), &root.join("source-cache")).unwrap();
    let open = |sender: &mut Files, now| {
        let mut out = Out::default(); out.peer = Peer::Udp;
        sender.call(1, commands::FilesOpen::ID, &key.encoded(), now, &mut out);
        for _ in 0..1_000 {
            sender.step(now, &[], &mut out).unwrap();
            if sender.opened[&7].answer.is_none() { return out.envelopes.into_iter().filter(|e| matches!(e, Envelope::Notify(_))).collect::<Vec<_>>() }
            let descriptors: Vec<_> = sender.descriptors().into_iter().map(|(fd, read, write)| (fd.host().unwrap(), read, write)).collect();
            crate::io::wait_on(&descriptors, None);
        }
        panic!("the initial directory read completes")
    };
    let initial = open(&mut sender, 0);
    assert!(initial.len() > 2);
    sender.call(2, commands::FilesCancel::ID, &api::StateCancelParams { object: 7 }.encoded(), 0, &mut Out::default());
    // The system can still report the files just made, which is work for now; a resend would be due later.
    for _ in 0..100 {
        if sender.deadline(0) != Some(0) { break }
        sender.step(0, &[], &mut Out::default()).unwrap();
    }
    assert_eq!(sender.deadline(0), None, "cancel stops the pending resend");
    let retained = open(&mut sender, 0);
    assert!(matches!(&retained[..], [Envelope::Notify(n)] if matches!(api::Notify::read(n.part,n.notify,&n.data),Some(api::Notify::Files(notify::Files::Root(_))))), "an unchanged explicit UDP reopen announces its retained root");
    let chunks = |pieces: &[Envelope]| pieces.iter().filter(|e| matches!(e, Envelope::Notify(n) if matches!(api::Notify::read(n.part,n.notify,&n.data),Some(api::Notify::Files(notify::Files::Chunk(_)))))).count();
    for lost in 0..=initial.len() + 2 {
        let at = lost as u64 * 2_000_000;
        sender.call(2, commands::FilesClose::ID, &api::FilesCloseParams { object: 7 }.encoded(), at, &mut Out::default());
        let pieces = open(&mut sender, at);
        let mut parent = Files::new(Helper::fixture(false), &root.join(format!("parent-{lost}"))).unwrap();
        let call = Envelope::Call(EnvelopeCall { route: 9, call: 1, part: PART, command: commands::FilesOpen::ID, params: key.encoded() });
        parent.relay(call, at, &mut Out::default());
        let host = parent.hosts.remove(&(9, 7)).unwrap();
        parent.hosts.insert((0, 7), host); // Route zero exposes emitted calls in Out.envelopes.
        assert_eq!(parent.deadline(at), None, "there is no receiver recovery timer");
        let mut down: Vec<_> = pieces.iter().enumerate().filter(|(i, _)| lost != pieces.len() && *i != lost).map(|(_, e)| e.clone()).collect();
        if lost < pieces.len() { down.reverse(); }
        let (mut shown, mut up, mut total) = (Vec::new(), Out::default(), chunks(&pieces));
        let mut drop_ack = lost == pieces.len() + 1;
        for round in 0..100 {
            let now = at + round * 1_000;
            let mut out = Out::default(); out.peer = Peer::Udp;
            sender.step(now, &[], &mut out).unwrap();
            down.extend(std::mem::take(&mut out.envelopes));
            for envelope in down { shown.extend(parent.heard(0, envelope, now, &mut up)); }
            for envelope in std::mem::take(&mut up.envelopes) {
                let Envelope::Call(call) = envelope else { panic!("a receiver only replies with commands") };
                if drop_ack && call.command == commands::FilesHave::ID && api::StateHaveParams::decode(&call.params).unwrap().root == sender.opened[&7].state.root() {
                    drop_ack = false;
                    continue;
                }
                sender.call(call.call, call.command, &call.params, now, &mut out);
            }
            total += chunks(&out.envelopes);
            down = out.envelopes;
            if sender.deadline(now).is_none() && down.is_empty() { break }
        }
        let mut want = Out::default();
        want.notify(0, &api::Notify::Files(notify::Files::Listing(expected(7, &top, &[]))));
        assert_eq!(shown, want.envelopes, "lost {lost}");
        assert_eq!((sender.deadline(at + 100_000), parent.deadline(at + 100_000)), (None, None));
        if lost > pieces.len() { assert_eq!(total, chunks(&pieces), "acks do not duplicate chunks"); }
        let mut out = Out::default(); out.peer = Peer::Udp;
        sender.step(at + 1_000_000, &[], &mut out).unwrap();
        parent.step(at + 1_000_000, &[], &mut out).unwrap();
        assert!(out.envelopes.is_empty());
        parent.end(0);
    }
    sender.end(0);
    drop(sender);
    std::fs::remove_dir_all(root).unwrap();
}

/// Optional raw link capture at the explicit test output path; no legacy System worker recording is enabled.
#[cfg(feature = "capture")]
struct Tape {
    writer: std::cell::RefCell<Option<captures::Writer<std::fs::File>>>,
    start: std::time::Instant,
}

#[cfg(feature = "capture")]
impl Tape {
    fn new() -> Self {
        Self::open(std::env::var_os("DISPATCH_TEST_CAPTURE"))
    }
    fn named(name: &str) -> Self {
        Self::open(std::env::var_os("DISPATCH_TEST_CAPTURE").map(|path| Path::new(&path).with_file_name(name).into_os_string()))
    }
    fn open(path: Option<std::ffi::OsString>) -> Self {
        let writer = path.map(|path| {
            let mut writer = captures::Writer::new(std::fs::File::create(path).unwrap()).unwrap();
            writer.push(&captures::Entry { stream: "link".into(), clock: 0, event: captures::Event::Open(captures::Open { kind: captures::Kind::FRAMES, name: Vec::new(), pid: Some(std::process::id()) }), error: None }).unwrap();
            writer
        });
        Self { writer: std::cell::RefCell::new(writer), start: std::time::Instant::now() }
    }
    fn clock(&self) -> u64 { self.start.elapsed().as_nanos().try_into().unwrap() }
    fn take(&self, buffer: &mut Vec<u8>) -> Vec<Envelope> {
        let raw = buffer.clone();
        let envelopes = crate::surface::envelopes(buffer).unwrap();
        if let Some(writer) = self.writer.borrow_mut().as_mut() { writer.frames("link", self.clock(), false, &raw[..raw.len() - buffer.len()]).unwrap(); }
        envelopes
    }
}

#[cfg(feature = "capture")]
impl Drop for Tape {
    fn drop(&mut self) {
        if let Some(mut writer) = self.writer.borrow_mut().take() {
            let _ = writer.push(&captures::Entry { stream: "link".into(), clock: self.clock(), event: captures::Event::Close, error: None });
            let _ = writer.finish();
        }
    }
}


/// Real protocol source, larger than one tree group: bytes stay in the cache file across a restart; the shared
/// state tree repairs only the missing or wrong chunks, and cache leases protect the completed copy independently.
#[test]
fn disk_cache_resumes_and_checks_the_state_tree() {
    use filestates::state::{Cached, Disk, Notify, Resend, CHUNK, cut};
    let root = scratch("disk-cache");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../protocol/swift/Sources/DispatchWire/Api.swift");
    let bytes = std::fs::read(&source).unwrap();
    let spec = Spec { digest: None, host: "host".into(), path: "/source".into(), revision: b"revision".to_vec(), length: bytes.len() as u64 };
    let mut disk = Disk::default();
    disk.send(std::fs::File::open(&source).unwrap(), Recovery::Ask).unwrap();
    let mut cache = Cache::open(&root.join("cache"), 0, std::sync::Arc::new(source::Native::default())).unwrap();
    let Open::Pending(mut writer) = cache.begin(APP, spec.clone()).unwrap() else { panic!("new cache entry") };
    let count = bytes.len().div_ceil(CHUNK);
    assert_eq!(writer.count(), count as u64);
    for (index, chunk) in cut(&bytes).enumerate().filter(|(i, _)| i % 2 == 1) { writer.put(index as u64, chunk).unwrap(); }
    assert_eq!(writer.put(count as u64, b"invalid").unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
    // In-range damaged data is accepted by the store; only the state tree checks it.
    writer.put(0, &vec![0; CHUNK]).unwrap();
    assert_eq!(cache.finish(writer, disk.root()).unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    drop(cache);
    let mut cache = Cache::open(&root.join("cache"), 0, std::sync::Arc::new(source::Native::default())).unwrap();
    let Open::Pending(writer) = cache.begin(APP, spec.clone()).unwrap() else { panic!("partial cache entry") };
    let mut replica = Replica::from(Cached::open(writer.file().unwrap()).unwrap());
    let rootnote = disk.announce(7);
    let mut resend = Resend::default();
    resend.sent(&rootnote, 0);
    replica.apply(rootnote);
    let mut sent = Vec::new();
    for round in 1..count + 10 {
        let now = round as u64 * 1_000;
        if let Some(request) = replica.reply(7) && resend.heard(&request, now) {
            match disk.answer(&request) {
                Answer::Reply(piece) => { resend.sent(&piece, now); replica.apply(piece); }
                Answer::Stream(runs) if !runs.is_empty() => {
                    let rootnote = disk.announce(7);
                    resend.sent(&rootnote, now);
                    replica.apply(rootnote);
                    for index in filestates::state::positions(&runs) {
                        let piece = disk.chunk(7, index).unwrap().unwrap();
                        if let Notify::Chunk(chunk) = &piece { sent.push(chunk.index); }
                        resend.sent(&piece, now);
                        replica.apply(piece);
                    }
                }
                Answer::Stream(_) => {},
            }
        }
        if resend.poll(now) {
            let piece = disk.announce(7);
            resend.sent(&piece, now);
            replica.apply(piece);
        }
        if replica.complete() && resend.deadline().is_none() { break }
    }
    assert_eq!(replica.state().map(|state| (state.root(), state.len())), Some((disk.root(), count)));
    sent.sort_unstable();
    // Only chunks 0 and 1 were contiguous. Chunk 0 was damaged, and the sparse tail is fetched again.
    assert_eq!(sent, (0..count as u64).filter(|index| *index != 1).collect::<Vec<_>>());
    drop(replica);
    let first = cache.finish(writer, disk.root()).unwrap();
    let Open::Ready(second) = cache.begin(APP, spec.clone()).unwrap() else { panic!("verified completed entry") };
    assert_eq!((&first.path, std::fs::read(&first.path).unwrap()), (&second.path, bytes.clone()));
    assert!(!cache.release(APP + 1, first.id));
    assert!(cache.release(APP, first.id));
    assert_eq!(cache.clean().unwrap(), cache::Clean { bytes: spec.length, removed: vec![] });
    assert!(cache.release(APP, second.id));
    assert_eq!(cache.clean().unwrap(), cache::Clean { bytes: 0, removed: vec![first.path] });
    std::fs::remove_dir_all(root).unwrap();
}

/// Host, raw revision and path remain the identity; a completed entry whose bytes changed never becomes a lease.
#[test]
fn disk_cache_keeps_identity_and_rejects_changed_completed_data() {
    use filestates::state::{CHUNK, cut};
    let root = scratch("disk-identity");
    let bytes = include_bytes!("../../Cargo.toml");
    let spec = Spec { digest: None, host: "host".into(), path: "/source".into(), revision: vec![1], length: bytes.len() as u64 };
    let mut cache = Cache::open(&root.join("cache"), u64::MAX, std::sync::Arc::new(source::Native::default())).unwrap();
    let Open::Pending(mut writer) = cache.begin(APP, spec.clone()).unwrap() else { panic!("new entry") };
    for (index, chunk) in cut(bytes).enumerate().rev() { writer.put(index as u64, chunk).unwrap(); }
    let expected = State::new(1, bytes).root();
    let ticket = cache.finish(writer, expected).unwrap();
    let Open::Pending(other) = cache.begin(APP, Spec { revision: vec![2], ..spec.clone() }).unwrap() else { panic!("another revision") };
    assert_ne!(spec.name(), Spec { digest: None, host: "another".into(), ..spec.clone() }.name());
    assert_ne!(spec.name(), Spec { path: "/another".into(), ..spec.clone() }.name());
    assert_eq!(other.count(), bytes.len().div_ceil(CHUNK) as u64);
    drop(other);
    assert!(cache.release(APP, ticket.id));
    std::fs::write(&ticket.path, bytes.iter().rev().copied().collect::<Vec<_>>()).unwrap();
    assert_eq!(cache.begin(APP, spec).unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    std::fs::remove_dir_all(root).unwrap();
}

/// A partial download no writer holds is kept for its grace to resume, unless the cache is over its limit once what LRU
/// could evict is gone: then it goes too, the oldest first. One a writer holds stays; a cache that keeps nothing (limit
/// zero) keeps partials for their grace as before.
#[test]
fn partial_downloads_no_writer_holds_are_evicted_for_size_last() {
    use filestates::state::cut;
    let bytes = include_bytes!("../../Cargo.toml");
    let spec = |path: &str| Spec { digest: None, host: "host".into(), path: path.into(), revision: vec![1], length: bytes.len() as u64 };
    let partial = |cache: &mut Cache, path: &str| {
        let Open::Pending(mut writer) = cache.begin(APP, spec(path)).unwrap() else { panic!("new entry") };
        for (index, chunk) in cut(bytes).enumerate() { writer.put(index as u64, chunk).unwrap(); }
        writer
    };
    for limit in [0, bytes.len() as u64 + 1] {
        let root = scratch(&format!("partial-evicted-{limit}"));
        let mut cache = Cache::open(&root.join("cache"), limit, std::sync::Arc::new(source::Native::default())).unwrap();
        drop(partial(&mut cache, "/old"));
        let held = partial(&mut cache, "/held");
        drop(partial(&mut cache, "/new"));
        let clean = cache.clean().unwrap();
        if limit == 0 {
            assert_eq!(clean.removed, Vec::<std::path::PathBuf>::new(), "a cache that keeps nothing keeps partials for their grace");
        } else {
            assert_eq!(clean.removed.len(), 2, "both partials no writer holds go: {clean:?}");
            assert_eq!(clean.bytes, bytes.len() as u64, "the held one stays");
        }
        drop(held);
        std::fs::remove_dir_all(root).unwrap();
    }
}

/// The actual fixture cache owns real public files; a lease, a restart and a release keep the same identity.
#[cfg(feature = "frames")]
#[test]
fn fixture_cache_paths_are_physical_private_and_stable() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let base = scratch("fixture-cache");
    let pattern = base.join("private-app/case/helper-%p.rpl.zst");
    let root = Cache::fixture(&base, &pattern).unwrap();
    assert_eq!(root.parent().unwrap(), base.canonicalize().unwrap().join("dt-journal/cache"));
    assert_eq!((root.metadata().unwrap().uid(), root.metadata().unwrap().mode() & 0o777), (base.metadata().unwrap().uid(), 0o700));
    assert_eq!(Cache::fixture(&base, &pattern.with_file_name("other-%p.rpl.zst")).unwrap(), root);
    assert_ne!(Cache::fixture(&base, &base.join("other-case/helper-%p.rpl.zst")).unwrap(), root);
    let bytes = b"fixture file contents";
    let spec = Spec { digest: None, host: "host".into(), path: b"/etc/hostname".to_vec(), revision: b"revision".to_vec(), length: bytes.len() as u64 };
    let mut cache = Cache::open(&root, 0, std::sync::Arc::new(source::Native::default())).unwrap();
    let Open::Pending(mut writer) = cache.begin(APP, spec.clone()).unwrap() else { panic!("first read") };
    writer.put(0, bytes).unwrap();
    let ticket = cache.finish(writer, filestates::state::State::new(1, bytes).root()).unwrap();
    assert_eq!((&ticket.path, std::fs::read(&ticket.path).unwrap()), (&root.join(spec.name()), bytes.to_vec()));
    assert!(!ticket.path.starts_with(pattern.parent().unwrap()));
    assert!(!cache.release(APP + 1, ticket.id));
    assert!(cache.release(APP, ticket.id));
    drop(cache);
    let mut cache = Cache::open(&root, 0, std::sync::Arc::new(source::Native::default())).unwrap();
    let Open::Ready(ticket) = cache.begin(APP, spec).unwrap() else { panic!("restart reuses physical file") };
    assert_eq!(std::fs::read(&ticket.path).unwrap(), bytes);
    assert!(cache.release(APP, ticket.id));
    assert_eq!(cache.clean().unwrap(), cache::Clean { bytes: 0, removed: vec![ticket.path] });
    drop(cache);
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(Cache::fixture(&base, &pattern).unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let saved = base.join("saved");
    std::fs::rename(&root, &saved).unwrap();
    std::os::unix::fs::symlink(&saved, &root).unwrap();
    assert_eq!(Cache::fixture(&base, &pattern).unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
    std::fs::remove_dir_all(base).unwrap();
}

/// A directory's listing is one notification; past `ENTRIES` entries or `LISTING` bytes it is cut, its first
/// entries by name kept, and says so (`truncated`), so it never reaches the envelope limit at which the app ends its
/// link. A host's listing past either ends the host's route instead.
#[test]
fn a_listing_is_cut_below_the_envelope_limit_and_says_so() {
    let entry = |n: usize, long: bool| api::FilesEntry { name: if long { format!("{n:0>250}") } else { format!("{n:08}") }.into_bytes(), size: 1, ..Default::default() };
    let many = api::FilesListing { entries: (0..ENTRIES + 10).map(|n| entry(n, false)).collect(), identity: None };
    let (cut, truncated) = bounded(many.clone());
    assert_eq!((cut.entries.len(), truncated, &cut.entries[..], ), (ENTRIES, true, &many.entries[..ENTRIES]));
    let long = api::FilesListing { entries: (0..60_000).map(|n| entry(n, true)).collect(), identity: None };
    let (cut, truncated) = bounded(long);
    let update = api::FilesListingUpdate { object: 1, below: Vec::new(), listing: cut, truncated };
    let mut bytes = Vec::new();
    messages::wire::sized(&mut bytes, |out| api::Envelope::Notify(api::EnvelopeNotify { route: 0, part: PART, notify: 0, data: api::Notify::Files(notify::Files::Listing(update.clone())).encoded() }).write(out));
    assert!(update.truncated && (bytes.len() as u64) < crate::surface::LIMIT / 2, "{} bytes", bytes.len());
    let few = api::FilesListing { entries: (0..10).map(|n| entry(n, false)).collect(), identity: None };
    assert_eq!(bounded(few.clone()), (few, false));
    assert!(hosted(&notify::Files::Listing(api::FilesListingUpdate { listing: many, ..Default::default() })).is_err(), "a host's listing past the bound");
}

/// A host's listings and probes, and the floors and seeds its reads left (`Stream`), are kept by its route only while it
/// lasts (`route_ended`): another route's stay. Route numbers are never used again, so a kept one would stay for the
/// helper's life.
#[test]
fn a_hosts_listings_probes_and_read_state_go_with_its_route() {
    if isolation::isolated() { return; }
    let root = scratch("route-ended");
    let mut parent = Files::new(Helper::fixture(false), &root.join("cache")).unwrap();
    let params = api::FilesOpenParams { object: 3, path: b"/work".to_vec(), deep: false }.encoded();
    for (route, call) in [(9, 1), (10, 2)] {
        parent.relay(Envelope::Call(EnvelopeCall { route, call, part: PART, command: commands::FilesOpen::ID, params: params.clone() }), 0, &mut Out::default());
        parent.probes.insert((route, call + 10), 3);
        parent.stream.remember(route, 3, call);
    }
    parent.route_ended(9);
    assert_eq!(parent.hosts.keys().copied().collect::<Vec<_>>(), vec![(10, 3)]);
    assert_eq!(parent.probes.keys().map(|(route, _)| *route).collect::<Vec<_>>(), vec![10]);
    assert_eq!(parent.stream.routes(), vec![10]);
    std::fs::remove_dir_all(root).unwrap();
}

/// A host's copy is never keyed by this helper's route number alone (each helper numbers its routes from 1, so another
/// session's route 1 is another host): with its content's full digest it is named by its content, the same on any
/// route; without one it is this session's alone, on that route.
#[test]
fn read_cache_keys_hosts_by_content_and_reuses_across_sessions_only_with_a_digest() {
    assert_eq!(stream::cache_host(1, true), stream::cache_host(7, true), "the same bytes on any route");
    let unsure = stream::cache_host(1, false);
    assert!(unsure.starts_with("session ") && unsure.ends_with(" route 1"), "no digest: this session's alone ({unsure})");
    assert_ne!(unsure, stream::cache_host(2, false));
    assert_ne!(unsure, stream::cache_host(1, true));
}

/// A copy keyed by its source's full digest is checked against it when it is filled and whenever it is used again: a
/// copy with other bytes under the same tree size and name is refused, and the digest is part of the name.
#[test]
fn a_copy_is_filled_and_used_again_only_for_its_sources_full_digest() {
    use filestates::state::{CHUNK, Disk, cut};
    let root = scratch("digest");
    let bytes = include_bytes!("../../Cargo.toml");
    let source = root.join("source");
    std::fs::write(&source, bytes).unwrap();
    // As a serving helper hashes the file it reads.
    let mut disk = Disk::default();
    disk.range(std::fs::File::open(&source).unwrap(), 0, bytes.len() as u64, filestates::state::Recovery::Ask).unwrap();
    let digest = disk.digest();
    let expected = State::new(1, bytes).root();
    assert_eq!(expected, disk.root());
    let spec = Spec { digest: Some(digest), host: stream::cache_host(1, true), path: "/source".into(), revision: expected.to_vec(), length: bytes.len() as u64 };
    assert_ne!(spec.name(), Spec { digest: None, ..spec.clone() }.name());
    let mut cache = Cache::open(&root.join("cache"), u64::MAX, std::sync::Arc::new(source::Native::default())).unwrap();
    // Another source's digest for the same name's bytes: the filled copy is refused.
    let mut wrong = digest;
    wrong[0] ^= 1;
    let Open::Pending(mut writer) = cache.begin(APP, Spec { digest: Some(wrong), ..spec.clone() }).unwrap() else { panic!("new entry") };
    for (index, chunk) in cut(bytes).enumerate() { writer.put(index as u64, chunk).unwrap(); }
    assert_eq!(cache.finish(writer, expected).unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    // Its own: filled, then used again; changed bytes after it are refused.
    let Open::Pending(mut writer) = cache.begin(APP, spec.clone()).unwrap() else { panic!("new entry") };
    for (index, chunk) in cut(bytes).enumerate() { writer.put(index as u64, chunk).unwrap(); }
    let ticket = cache.finish(writer, expected).unwrap();
    assert!(cache.release(APP, ticket.id));
    let Open::Ready(again) = cache.begin(APP, spec.clone()).unwrap() else { panic!("a ready copy") };
    assert!(cache.release(APP, again.id));
    assert_eq!(bytes.len().div_ceil(CHUNK), disk.len());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn active_downloads_share_a_budget_and_resume_only_recorded_bytes() {
    let root = scratch("active-budget");
    let mut cache = Cache::open(&root.join("cache"), 0, std::sync::Arc::new(source::Native::default())).unwrap();
    let spec = Spec { digest: None, host: "host".into(), path: "/source".into(), revision: vec![1], length: stream::SIZE };
    let other = Spec { path: "/other".into(), length: 1, ..spec.clone() };
    let Open::Pending(mut writer) = cache.begin(APP, spec.clone()).unwrap() else { unreachable!() };
    assert_eq!(cache.begin(APP, other.clone()).unwrap_err().kind(), std::io::ErrorKind::QuotaExceeded);
    assert!(writer.put(1 << 20, &vec![1; CHUNK]).is_err());
    writer.put(0, &vec![1; CHUNK]).unwrap();
    writer.put(2, &vec![2; CHUNK]).unwrap();
    writer.file().unwrap().set_len(64 << 20).unwrap();
    drop(writer);
    drop(cache.begin(APP, other).unwrap());
    let Open::Pending(writer) = cache.begin(APP, spec).unwrap() else { unreachable!() };
    assert_eq!(writer.file().unwrap().metadata().unwrap().len(), CHUNK as u64);
    drop(writer);
    std::fs::remove_dir_all(root).unwrap();
}
