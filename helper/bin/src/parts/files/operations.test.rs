use super::*;
/// Native paths remain byte-for-byte distinct through listing, guarded reads, cache identities and release.
#[cfg(target_os = "linux")]
#[test]
fn byte_paths_and_names_survive_the_files_surface() {
    if isolation::isolated() { return; }
    let root = scratch("byte-paths");
    let directory = root.join(std::ffi::OsString::from_vec(vec![b'd', 0xff]));
    std::fs::create_dir(&directory).unwrap();
    let mut client = Client::new();
    for (name, bytes) in [(vec![b'f', 0x80], b"first".as_slice()), (vec![b'f', 0x81], b"second")] {
        std::fs::write(directory.join(std::ffi::OsString::from_vec(name)), bytes).unwrap();
    }
    assert_eq!(client.listing(&directory), expected(91, &directory, &[]).listing);
    let mut copies = Vec::new();
    for (object, name, content) in [(92, vec![b'f', 0x80], b"first".to_vec()), (93, vec![b'f', 0x81], b"second".to_vec())] {
        let path = directory.join(std::ffi::OsString::from_vec(name));
        let guard = revision(&path);
        let read = client.request::<commands::FilesRead>(api::FilesReadParams { object, path: path.into_os_string().into_encoded_bytes(), revision: Some(guard.clone()), ..Default::default() }).unwrap();
        copies.push(read.path.clone());
        assert_eq!((cached(&read), read.revision), (content, Some(guard)));
        client.request::<commands::FilesRelease>(api::FilesReleaseParams { path: read.path, ..Default::default() }).unwrap();
    }
    assert_ne!(copies[0], copies[1]);
    client.close();
    std::fs::remove_dir_all(root).unwrap();
}
use std::os::unix::fs::MetadataExt;

#[test]
fn a_folder_read_answers_is_directory_and_files_still_read() {
    if isolation::isolated() { return; }
    let root = scratch("read-folder");
    std::fs::create_dir(root.join("src")).unwrap();
    std::fs::write(root.join("a.txt"), b"hello").unwrap();
    let mut client = Client::new();
    let read = |path: PathBuf| api::FilesReadParams { object: 91, path: path.into_os_string().into_encoded_bytes(),
        length: Some(64), ..Default::default() };
    assert!(matches!(client.request::<commands::FilesRead>(read(root.join("src"))),
        Err(Outcome::Error(error)) if error.starts_with("is_directory")));
    let file = client.request::<commands::FilesRead>(read(root.join("a.txt"))).unwrap();
    assert_eq!(cached(&file), b"hello");
    client.request::<commands::FilesRelease>(api::FilesReleaseParams { path: file.path, ..Default::default() }).unwrap();
    assert!(matches!(client.request::<commands::FilesRead>(read(root.join("gone"))),
        Err(Outcome::Error(error)) if error.starts_with("not_found")));
    // The existing recorded native error keeps the kind, so a replay gives the same public code.
    let error = std::io::Error::from(std::io::ErrorKind::IsADirectory);
    let replayed = crate::value::failure(&crate::value::error(&error)).unwrap();
    assert_eq!(replayed.kind(), std::io::ErrorKind::IsADirectory);
    client.close();
    std::fs::remove_dir_all(root).unwrap();
}

struct Client {
    app: UnixStream,
    server: Serving,
    buffer: Vec<u8>,
    notes: Vec<api::Notify>,
    call: u64,
    #[cfg(feature = "capture")]
    tape: Tape,
}
impl Client {
    fn new() -> Self {
        let (app, server) = serving(Peer::App);
        Self { app, server, buffer: Vec::new(), notes: Vec::new(), call: 0,
            #[cfg(feature = "capture")]
            tape: Tape::named(&format!("{}.rpl.zst",std::thread::current().name().unwrap().rsplit("::").next().unwrap())) }
    }
    fn request<C: Call>(&mut self, params: C::Params) -> Result<C::Result, Outcome> {
        self.call += 1;
        let mut bytes = Vec::new();
        let command = C::command(params);
        messages::wire::sized(&mut bytes, |w| Envelope::Call(EnvelopeCall { route: 0, call: self.call, part: C::PART, command: C::ID, params: command.encoded() }).write(w));
        self.app.write_all(&bytes).unwrap();
        #[cfg(feature = "capture")]
        if let Some(writer) = self.tape.writer.borrow_mut().as_mut() { writer.frames("link", self.tape.clock(), true, &bytes).unwrap(); }
        for _ in 0.. {
            let mut bytes = [0; 65536];
            let n = match self.app.read(&mut bytes) { Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue, n => n.unwrap() };
            assert!(n > 0, "helper ended");
            self.buffer.extend_from_slice(&bytes[..n]);
            #[cfg(feature = "capture")]
            let envelopes = self.tape.take(&mut self.buffer);
            #[cfg(not(feature = "capture"))]
            let envelopes = crate::surface::envelopes(&mut self.buffer).unwrap();
            let mut result = None;
            for envelope in envelopes {
                match envelope {
                    Envelope::Notify(n) if n.part == PART => self.notes.push(api::Notify::read(n.part, n.notify, &n.data).unwrap()),
                    Envelope::Result(r) if r.call == self.call => result = Some(match r.outcome { Outcome::Ok(bytes) => Ok(C::read_result(&bytes).unwrap()), other => Err(other) }),
                    _ => {}
                }
            }
            if let Some(result) = result { return result }
        }
        unreachable!()
    }
    fn listing(&mut self, path: &Path) -> api::FilesListing {
        self.request::<commands::FilesOpen>(api::FilesOpenParams { object: 91, path: path.as_os_str().as_encoded_bytes().to_vec(), deep: false }).unwrap();
        self.notes.iter().rev().find_map(|n| match n { api::Notify::Files(notify::Files::Listing(l)) if l.object == 91 => Some(l.listing.clone()), _ => None }).unwrap()
    }
    fn close(mut self) { self.server.close().unwrap().unwrap(); }
}
fn identity(path: &Path) -> api::FilesIdentity {
    let m = std::fs::metadata(path).unwrap();
    api::FilesIdentity { device: m.dev(), inode: m.ino() }
}
fn revision(path: &Path) -> api::FilesRevision {
    let m = std::fs::metadata(path).unwrap();
    api::FilesRevision { kind:api::FilesKind::FILE,size:m.len(),device:m.dev(),inode:m.ino(),
        modified_ns:m.mtime()*1_000_000_000+m.mtime_nsec(),changed_ns:m.ctime()*1_000_000_000+m.ctime_nsec() }
}
fn cached(read: &api::FilesReadResult) -> Vec<u8> {
    std::fs::read(std::ffi::OsString::from_vec(read.path.clone())).unwrap()
}

/// The retired app's summary and target-kind contract, through the registered surface; all listing fields checked.
#[test]
fn summary_and_symlink_targets() {
    if isolation::isolated() { return; }
    let root = scratch("operations-summary");
    std::fs::create_dir(root.join("dir")).unwrap();
    for (name, bytes) in [("a", b"hello".as_slice()), (".hidden", b"secret"), ("dir/b", b"12345678")] { std::fs::write(root.join(name), bytes).unwrap(); }
    for (name, target) in [("link", "a"), ("folder", "dir"), ("dangling", "gone")] { std::os::unix::fs::symlink(target, root.join(name)).unwrap(); }
    let mut client = Client::new();
    assert_eq!(client.request::<commands::FilesSummary>(api::FilesSummaryParams { path: root.as_os_str().as_encoded_bytes().to_vec(), limit: 0 }).unwrap(),
        api::FilesSummary { files: 6, folders: 1, bytes: 19, truncated: false });
    assert_eq!(client.listing(&root), expected(91, &root, &[]).listing);
    client.close();
    std::fs::remove_dir_all(root).unwrap();
}

/// A folder below that cannot be read is counted, its contents are not, and the totals say they are short ("at least"),
/// as a Mac refusing a place it guards leaves them (upstream 0.1.10 listing.test.rs, summary.test.rs). As root it reads.
#[test]
fn a_summary_with_an_unreadable_folder_is_truncated() {
    use std::os::unix::fs::PermissionsExt;
    if isolation::isolated() { return; }
    let root = scratch("operations-summary-locked");
    std::fs::create_dir_all(root.join("locked")).unwrap();
    for (name, bytes) in [("a", b"hello".as_slice()), ("locked/hidden", &[0; 100])] { std::fs::write(root.join(name), bytes).unwrap(); }
    std::fs::set_permissions(root.join("locked"), std::fs::Permissions::from_mode(0o000)).unwrap();
    let locked = std::fs::read_dir(root.join("locked")).is_err();
    let mut client = Client::new();
    let totals = client.request::<commands::FilesSummary>(api::FilesSummaryParams { path: root.as_os_str().as_encoded_bytes().to_vec(), limit: 0 }).unwrap();
    let expected = if locked { api::FilesSummary { files: 1, folders: 1, bytes: 5, truncated: true } } else { api::FilesSummary { files: 2, folders: 1, bytes: 105, truncated: false } };
    assert_eq!(totals, expected);
    client.close();
    std::fs::set_permissions(root.join("locked"), std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

/// Atomic guarded writes; archive copy with keep-both naming, and both kinds of transfer cleaned on disconnect.
#[test]
fn writes_archives_names_and_disconnect() {
    if isolation::isolated() { return; }
    let root = scratch("operations-copy");
    let (source, target) = (root.join("source"), root.join("target"));
    for folder in [&source, &target] { std::fs::create_dir(folder).unwrap(); }
    let mut client = Client::new();
    let parent = client.listing(&source).identity.unwrap();
    let path = source.join("a.txt");
    let bytes = b"hello".to_vec();
    let write = api::FilesWriteParams { path: path.as_os_str().as_encoded_bytes().to_vec(), bytes: bytes.clone(), mode: Some(0o600), replace: false, parent: parent.clone(), replaced: None };
    let written = client.request::<commands::FilesWrite>(write.clone()).unwrap();
    assert_eq!((written, std::fs::read(&path).unwrap(), std::fs::metadata(&path).unwrap().mode() & 0o777), (revision(&path), bytes, 0o600));
    assert!(matches!(client.request::<commands::FilesWrite>(write.clone()), Err(Outcome::Error(e)) if e.starts_with("exists")));
    let replacement = api::FilesWriteParams { bytes: b"again".to_vec(), replace: true, replaced: Some(identity(&path)), ..write };
    assert_eq!(client.request::<commands::FilesWrite>(replacement).unwrap().size, 5);
    for name in ["Makefile", "archive.tar.gz", ".env", "notes."] { std::fs::write(source.join(name), b"new").unwrap(); }
    for name in ["Photos.app", "build"] { std::fs::create_dir(source.join(name)).unwrap(); }
    let names = ["a.txt", "Makefile", "archive.tar.gz", ".env", "notes.", "Photos.app", "build"];
    for name in names { if source.join(name).is_dir() { std::fs::create_dir(target.join(name)).unwrap(); } else { std::fs::write(target.join(name), b"old").unwrap(); } }
    std::fs::write(target.join("a 2.txt"), b"older").unwrap();
    let packed = client.request::<commands::FilesPack>(api::FilesPackParams { transfer: "out".into(), base: source.as_os_str().as_encoded_bytes().to_vec(), paths: names.iter().map(|n| source.join(n).into_os_string().into_encoded_bytes()).collect(), limit: 0 }).unwrap();
    assert_eq!((packed.entries, packed.files, packed.folders, packed.bytes, packed.skipped), (7, 5, 2, 17, 0));
    let read = client.request::<commands::FilesRead>(api::FilesReadParams { object: 2, path: packed.archive.clone(), ..Default::default() }).unwrap();
    let archive = cached(&read);
    assert_eq!(archive.len() as u64, packed.size);
    client.request::<commands::FilesRelease>(api::FilesReleaseParams { path: read.path, ..Default::default() }).unwrap();
    let open = api::FilesUnpackOpenParams { strip_executable: false, transfer: "in".into(), entries: packed.entries, bytes: packed.bytes, kinds: packed.kinds.clone(), target: target.as_os_str().as_encoded_bytes().to_vec(), policy: api::FilesPolicy::KEEP, names: names.iter().map(|n| n.as_bytes().to_vec()).collect(), parent: client.listing(&target).identity.unwrap(), replacements: Vec::new() };
    let opened = client.request::<commands::FilesUnpackOpen>(open.clone()).unwrap();
    assert_eq!(opened.transfer, "in");
    for chunk in archive.chunks(37) { client.request::<commands::FilesUnpackWrite>(api::FilesUnpackWriteParams { transfer: "in".into(), bytes: chunk.to_vec() }).unwrap(); }
    let result = client.request::<commands::FilesUnpackClose>(api::FilesUnpackCloseParams { transfer: "in".into(), commit: true }).unwrap();
    assert_eq!(result, api::FilesUnpacked { entries: 7, bytes: 17, replaced: 0, kept: 7, skipped: 0 });
    let mut arrived: Vec<_> = std::fs::read_dir(&target).unwrap().map(|e|e.unwrap().file_name().into_string().unwrap()).collect(); arrived.sort();
    let mut expected: Vec<_> = names.iter().map(|n|n.to_string()).chain(["a 2.txt", "a 3.txt", "Makefile 2", "archive.tar 2.gz", ".env 2", "notes. 2", "Photos.app 2", "build 2"].map(str::to_string)).collect(); expected.sort();
    assert_eq!(arrived, expected);
    assert_eq!(std::fs::read(target.join("a 3.txt")).unwrap(), b"again");
    assert!(!Path::new(&std::ffi::OsString::from_vec(opened.staging)).exists());
    client.request::<commands::FilesPackDrop>(api::FilesTransferParams { transfer: "out".into() }).unwrap();
    assert!(!Path::new(&std::ffi::OsString::from_vec(packed.archive)).exists());
    let abandoned = client.request::<commands::FilesUnpackOpen>(api::FilesUnpackOpenParams { transfer: "left".into(), ..open }).unwrap();
    client.request::<commands::FilesUnpackWrite>(api::FilesUnpackWriteParams { transfer: "left".into(), bytes: archive[..100].to_vec() }).unwrap();
    let leftover = client.request::<commands::FilesPack>(api::FilesPackParams { transfer: "left".into(), base: source.as_os_str().as_encoded_bytes().to_vec(), paths: vec![path.into_os_string().into_encoded_bytes()], limit: 0 }).unwrap();
    client.close();
    assert_eq!((Path::new(&std::ffi::OsString::from_vec(abandoned.staging)).exists(), Path::new(&std::ffi::OsString::from_vec(leftover.archive)).exists()), (false, false));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn revision_guarded_windows() {
    if isolation::isolated() { return; }
    let root = scratch("operations-windows");
    let path = root.join("source");
    let bytes: Vec<u8> = (0..300_000).map(|i| (i * 31 + 7) as u8).collect();
    std::fs::write(&path, &bytes).unwrap();
    let mut client = Client::new();
    let mut version = None;
    for (object, offset, length) in [(1, 0, None), (2, 0, Some(4096)), (3, 4096, Some(4096)), (4, 299990, Some(4096)), (5, 400000, Some(10)), (6, 0, Some(0))] {
        let read = client.request::<commands::FilesRead>(api::FilesReadParams { object, path: path.as_os_str().as_encoded_bytes().to_vec(), offset, length, revision: version.clone(), blob: None }).unwrap();
        let end = length.map_or(bytes.len(), |length| (offset + length).min(bytes.len() as u64) as usize);
        assert_eq!(cached(&read), bytes[offset.min(bytes.len() as u64) as usize..end]);
        assert_eq!(read.revision,Some(revision(&path)));
        version = read.revision;
        client.request::<commands::FilesRelease>(api::FilesReleaseParams { path: read.path, ..Default::default() }).unwrap();
    }
    std::fs::write(&path, b"changed").unwrap();
    assert!(matches!(client.request::<commands::FilesRead>(api::FilesReadParams { object: 9, path: path.into_os_string().into_encoded_bytes(), offset: 8192, length: Some(4096), revision:version, blob: None }), Err(Outcome::Error(e)) if e.starts_with("changed")));
    client.close();
    std::fs::remove_dir_all(root).unwrap();
}

/// Real Git tree blob fixtures exercise the current typed read/cache path for whole files,
/// guarded windows, empty windows and rejected revisions; no retired frame decoder is involved.
#[test]
fn recorded_windows_and_failures() {
    if isolation::isolated() { return; }
    let fixtures=Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/files/fixtures/tree/blobs");
    let mut paths=std::fs::read_dir(fixtures).unwrap().map(|entry|entry.unwrap().path()).collect::<Vec<_>>();
    paths.sort();
    let mut client=Client::new();
    let mut count=0;
    let mut failures=0;
    for path in paths {
        let bytes=std::fs::read(&path).unwrap();
        let version=revision(&path);
        for (offset,length) in [(0,None),(0,Some(4096)),(4096,Some(4096)),(bytes.len().saturating_sub(10) as u64,Some(4096)),(bytes.len() as u64+1,Some(4096)),(0,Some(0))] {
            let read=client.request::<commands::FilesRead>(api::FilesReadParams {object:7,path:path.as_os_str().as_encoded_bytes().to_vec(),offset,length,revision:Some(version.clone()),blob:None}).unwrap();
            let start=offset.min(bytes.len() as u64) as usize;
            let end=length.map_or(bytes.len(),|length|(offset+length).min(bytes.len() as u64) as usize);
            assert_eq!((cached(&read),read.revision),(bytes[start..end].to_vec(),Some(version.clone())));
            client.request::<commands::FilesRelease>(api::FilesReleaseParams {path:read.path,..Default::default()}).unwrap();
            count+=1;
        }
        let mut stale=version;
        stale.inode^=1;
        match client.request::<commands::FilesRead>(api::FilesReadParams {object:7,path:path.as_os_str().as_encoded_bytes().to_vec(),revision:Some(stale),..Default::default()}) {
            Err(Outcome::Error(error))=>{assert!(error.starts_with("changed"));failures+=1;},
            other=>panic!("a stale revision must fail: {other:?}"),
        }
    }
    assert!(count>6 && failures>0,"the corpus includes windows and rejected reads");
    client.close();
}

/// files.save: replaces only the revision the text was edited from, creates only where nothing is, and leaves everything
/// about the file but its bytes as it was: mode, symlink, hard links, attributes.
#[test]
fn an_edited_file_is_saved_over_its_own_revision_only() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    if isolation::isolated() { return; }
    let root = scratch("operations-save");
    let mut client = Client::new();
    let bytes = |path: &Path| path.as_os_str().as_encoded_bytes().to_vec();
    let mut save = |path: &Path, text: &[u8], expected: Option<api::FilesRevision>| client.request::<commands::FilesSave>(api::FilesSaveParams { path: bytes(path), bytes: text.to_vec(), expected });
    let failed = |result: Result<api::FilesRevision, Outcome>, code: &str| assert!(matches!(&result, Err(Outcome::Error(e)) if e.starts_with(code)), "{code}: {result:?}");
    let read = |path: &Path| std::fs::read(path).unwrap();
    let mode = |path: &Path| std::fs::metadata(path).unwrap().mode() & 0o7777;

    // Created, then saved again from the revision each save answers with.
    let path = root.join("run.sh");
    let first = save(&path, b"one", None).unwrap();
    assert_eq!((first.clone(), read(&path)), (revision(&path), b"one".to_vec()));
    failed(save(&path, b"two", None), "exists");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o750)).unwrap();
    failed(save(&path, b"two", Some(first)), "changed");
    let second = save(&path, b"two", Some(revision(&path))).unwrap();
    assert_eq!((second.clone(), read(&path), mode(&path)), (revision(&path), b"two".to_vec(), 0o750));

    // Rewritten in place meanwhile (the same inode, as an agent's edit): refused, and the other edit stays.
    std::fs::write(&path, b"theirs").unwrap();
    assert_eq!(revision(&path).inode, second.inode);
    failed(save(&path, b"mine", Some(second.clone())), "changed");
    assert_eq!(read(&path), b"theirs");
    std::fs::remove_file(&path).unwrap();
    failed(save(&path, b"mine", Some(second)), "not_found");

    // Through a symlink: the target changes, the link stays.
    let (target, link) = (root.join("target"), root.join("link"));
    std::fs::write(&target, b"old").unwrap();
    symlink("target", &link).unwrap();
    save(&link, b"new", Some(revision(&target))).unwrap();
    assert_eq!((read(&target), std::fs::read_link(&link).unwrap()), (b"new".to_vec(), PathBuf::from("target")));
    failed(save(&link, b"new", None), "exists");

    // A hard link's other name sees the edit: written in place, shorter than before.
    let (one, two) = (root.join("one"), root.join("two"));
    std::fs::write(&one, b"longer contents").unwrap();
    std::fs::hard_link(&one, &two).unwrap();
    let inode = revision(&one).inode;
    let saved = save(&one, b"short", Some(revision(&one))).unwrap();
    assert_eq!((saved.clone(), saved.inode, read(&two)), (revision(&one), inode, b"short".to_vec()));

    // A folder nothing can be made in still has files that can be written; a read-only file cannot (root may do both).
    let folder = root.join("locked");
    std::fs::create_dir(&folder).unwrap();
    let (inside, fixed) = (folder.join("a"), root.join("fixed"));
    std::fs::write(&inside, b"a").unwrap();
    std::fs::write(&fixed, b"fixed").unwrap();
    std::fs::set_permissions(&fixed, std::fs::Permissions::from_mode(0o444)).unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
    save(&inside, b"b", Some(revision(&inside))).unwrap();
    assert_eq!(read(&inside), b"b");
    if std::fs::OpenOptions::new().write(true).open(&fixed).is_err() {
        failed(save(&folder.join("new"), b"", None), "permission_denied");
        failed(save(&fixed, b"mine", Some(revision(&fixed))), "permission_denied");
        assert_eq!((read(&fixed), mode(&fixed)), (b"fixed".to_vec(), 0o444));
    }
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();

    // Never a folder, and nothing is left beside the files.
    failed(save(&folder, b"", Some(revision(&folder))), "changed");
    client.close();
    let mut left: Vec<_> = std::fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    left.sort();
    assert_eq!(left, ["fixed", "link", "locked", "one", "target", "two"]);
    std::fs::remove_dir_all(root).unwrap();
}

/// An extended attribute (on a Mac also what Finder tags and quarantine are) survives a save.
#[cfg(target_os = "macos")]
#[test]
fn a_saved_file_keeps_its_extended_attributes() {
    if isolation::isolated() { return; }
    let root = scratch("operations-save-attributes");
    let path = root.join("a.txt");
    std::fs::write(&path, b"old").unwrap();
    let attribute = |arguments: &[&str]| std::process::Command::new("/usr/bin/xattr").args(arguments).arg(&path).output().unwrap();
    assert!(attribute(&["-w", "com.example.note", "kept"]).status.success());
    let mut client = Client::new();
    client.request::<commands::FilesSave>(api::FilesSaveParams { path: path.as_os_str().as_encoded_bytes().to_vec(), bytes: b"new".to_vec(), expected: Some(revision(&path)) }).unwrap();
    client.close();
    assert_eq!((std::fs::read(&path).unwrap(), attribute(&["-p", "com.example.note"]).stdout), (b"new".to_vec(), b"kept\n".to_vec()));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn malformed_operations_fail_as_calls() {
    if isolation::isolated() { return; }
    let root = scratch("malformed-operations");
    let helper = Helper::fixture(false);
    let mut files = Files::new(helper,&root.join("cache")).unwrap();
    for command in [commands::FilesSummary::ID,commands::FilesWrite::ID,commands::FilesSave::ID,commands::FilesPack::ID,commands::FilesPackDrop::ID,commands::FilesUnpackOpen::ID,commands::FilesUnpackWrite::ID,commands::FilesUnpackClose::ID,
        commands::FilesMkdir::ID,commands::FilesMove::ID,commands::FilesRemove::ID] {
        let mut out = Out::default();files.call(1,command,&[0xff],0,&mut out);
        assert_eq!(out.envelopes,vec![Envelope::Result(api::EnvelopeResult { route:0,call:1,outcome:Outcome::Error("files operation params do not read".into()) })]);
    }
    files.end(0);drop(files);std::fs::remove_dir_all(root).unwrap();
}

/// files.mkdir, files.move and files.remove through the link, as the app's drop uses them (stage in the temp folder,
/// move each copy to the place Finder named, remove the stage): a move on one mount is a rename (the same inode), to
/// another mount a copy (another inode) keeping bytes and permissions with the original gone, as Foundation's moveItem
/// does; neither replaces what is there.
#[cfg(target_os = "linux")]
#[test]
fn moves_rename_or_copy_and_never_replace() {
    use std::os::unix::fs::PermissionsExt;
    if isolation::isolated() { return; }
    // The namespace's account is the bed's, its tmux folder and home private already; Helper::start's guard asks for
    // a TMUX_TMPDIR and a HOME other than the default ones. SAFETY: the only test of this run: nothing reads meanwhile.
    unsafe { std::env::set_var("TMUX_TMPDIR", "/tmp/tmux"); std::env::set_var("HOME", "/tmp/files") };
    // The namespace's /tmp is a mount of its own over the run's folder: /tmp/x and TMPDIR/x are one file on two mounts.
    let (stage, other) = (Path::new("/tmp/stage"), std::env::temp_dir());
    let bytes = |path: &Path| path.as_os_str().as_encoded_bytes().to_vec();
    let mut client = Client::new();
    client.request::<commands::FilesMkdir>(api::FilesPathParams { path: bytes(stage) }).unwrap();
    for name in ["near.txt", "far.txt", "taken.txt"] { std::fs::write(stage.join(name), name).unwrap(); }
    std::fs::set_permissions(stage.join("far.txt"), std::fs::Permissions::from_mode(0o640)).unwrap();
    std::fs::write("/tmp/taken.txt", b"other").unwrap();
    let inode = |path: &Path| std::fs::metadata(path).unwrap().ino();
    let (near, far) = (inode(&stage.join("near.txt")), inode(&stage.join("far.txt")));
    let mut moved = |from: &Path, to: &Path| client.request::<commands::FilesMove>(api::FilesMoveParams { from: bytes(from), to: bytes(to) });
    moved(&stage.join("near.txt"), Path::new("/tmp/near.txt")).unwrap();
    moved(&stage.join("far.txt"), &other.join("far.txt")).unwrap();
    let refused = matches!(moved(&stage.join("taken.txt"), Path::new("/tmp/taken.txt")), Err(Outcome::Error(e)) if e.starts_with("exists"));
    client.request::<commands::FilesRemove>(api::FilesPathParams { path: bytes(stage) }).unwrap();
    client.close();
    let far_path = other.join("far.txt");
    assert_eq!((inode(Path::new("/tmp/near.txt")) == near, inode(&far_path) == far, std::fs::read(&far_path).unwrap(),
        std::fs::metadata(&far_path).unwrap().permissions().mode() & 0o777, std::fs::read("/tmp/taken.txt").unwrap(), refused, stage.exists()),
        (true, false, b"far.txt".to_vec(), 0o640, b"other".to_vec(), true, false));
}

#[test]
fn zero_retention_cleans_released_entries_of_every_size() {
    let root = scratch("zero-retention");
    let mut cache = Cache::open(&root.join("cache"),0,std::sync::Arc::new(super::super::source::Native::default())).unwrap();
    let content = include_bytes!("../../../Cargo.toml").repeat(2);
    for length in [0,1,CHUNK+1] {
        let bytes = &content[..length];
        let spec = Spec { digest: None, host:String::new(),path:format!("/{length}").into_bytes(),revision:Vec::new(),length:length as u64 };
        let Open::Pending(mut writer) = cache.begin(APP,spec.clone()).unwrap() else { panic!("new entry") };
        for (index,chunk) in bytes.chunks(CHUNK).enumerate() { writer.put(index as u64,chunk).unwrap(); }
        let first = cache.finish(writer,State::new(1,bytes).root()).unwrap();
        let Open::Ready(second) = cache.begin(APP,spec).unwrap() else { panic!("completed entry") };
        cache.release(APP,first.id);
        assert_eq!(cache.clean().unwrap(),cache::Clean { bytes:length as u64,removed:Vec::new() });
        cache.release(APP,second.id);
        assert_eq!(cache.clean().unwrap(),cache::Clean { bytes:0,removed:vec![first.path] });
    }
    std::fs::remove_dir_all(root).unwrap();
}
