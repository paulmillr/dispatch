use super::*;
use std::{path::PathBuf, time::{Duration, Instant}};

/// Several client adapters on the same reactor share the physical helper, as factory_on does.
struct Scene { root: PathBuf, helper: Helper, serial: u64 }
impl Scene {
    fn new(name: &str) -> Self {
        let root = scratch(name);
        std::fs::create_dir(root.join("source")).unwrap();
        std::fs::write(root.join("source/notes.txt"), b"a copy kept on its helper\n").unwrap();
        Self { root, helper: Helper::fixture(false), serial: 0 }
    }
    fn client(&mut self) -> Client {
        self.serial += 1;
        Client { files: Files::new(self.helper.clone(), &self.root.join(format!("cache-{}", self.serial))).unwrap(), call: 0, now: 100 }
    }
    fn source(&self) -> PathBuf { self.root.join("source") }
}
impl Drop for Scene { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.root); } }

struct Client { files: Files, call: u64, now: u64 }
impl Client {
    fn request<C: Call>(&mut self, params: C::Params) -> Result<C::Result, Outcome> {
        self.call += 1;
        let mut out = Out::default();
        self.files.call(self.call, C::ID, &C::command(params).encoded(), self.now, &mut out);
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            for envelope in out.envelopes.drain(..) {
                if let Envelope::Result(result) = envelope {
                    if result.call == self.call {
                        return match result.outcome { Outcome::Ok(bytes) => Ok(C::read_result(&bytes).unwrap()), error => Err(error) };
                    }
                }
            }
            assert!(Instant::now() < until, "files call {} timed out", C::ID);
            self.files.step(self.now, &[], &mut out).unwrap();
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    fn pack(&mut self, transfer: &str, base: &Path) -> Result<api::FilesPacked, Outcome> {
        self.request::<commands::FilesPack>(api::FilesPackParams { transfer: transfer.into(),
            base: base.as_os_str().as_encoded_bytes().to_vec(),
            paths: vec![base.join("notes.txt").into_os_string().into_encoded_bytes()], limit: 0 })
    }
    fn drop_pack(&mut self, transfer: &str) -> Result<(), Outcome> {
        self.request::<commands::FilesPackDrop>(api::FilesTransferParams { transfer: transfer.into() })
    }
    fn read(&mut self, path: &[u8]) -> Result<Vec<u8>, Outcome> {
        let read = self.request::<commands::FilesRead>(api::FilesReadParams { object: 1, path: path.to_vec(), ..Default::default() })?;
        let bytes = std::fs::read(std::ffi::OsString::from_vec(read.path.clone())).unwrap();
        self.request::<commands::FilesRelease>(api::FilesReleaseParams { path: read.path, ..Default::default() }).unwrap();
        Ok(bytes)
    }
    fn close(&mut self) -> std::io::Result<()> {
        let until = Instant::now() + Duration::from_secs(10);
        while !self.files.close(crate::parts::Close::End, self.now, &mut Out::default())? {
            if Instant::now() >= until { return Err(std::io::Error::other("files cleanup timed out")); }
            std::thread::sleep(Duration::from_millis(1));
        }
        self.files.end(self.now);
        Ok(())
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        if !self.files.closed {
            if let Err(error) = self.close() {
                if std::thread::panicking() { eprintln!("files cleanup: {error}"); }
                else { panic!("files cleanup: {error}"); }
            }
        }
    }
}
fn archive(packed: &api::FilesPacked) -> PathBuf {
    std::ffi::OsString::from_vec(packed.archive.clone()).into()
}
fn error(outcome: Outcome) -> String {
    let Outcome::Error(error) = outcome else { panic!("{outcome:?}") };
    error
}

#[test]
fn kept_archives_are_bounded_per_connection_and_per_helper() {
    if isolation::isolated() { return; }
    let mut scene = Scene::new("pack-budget");
    let base = scene.source();
    let (mut own, mut eight, mut nine, mut ten) = (scene.client(), scene.client(), scene.client(), scene.client());
    let one = own.pack("one", &base).unwrap();
    let two = own.pack("two", &base).unwrap();
    let full = error(own.pack("three", &base).unwrap_err());
    assert!(full.starts_with("limit:"), "{full}");
    assert!(full.contains("wait for the current copy to finish"), "{full}");
    assert!(archive(&one).exists() && archive(&two).exists());
    assert!(error(eight.drop_pack("one").unwrap_err()).starts_with("invalid_request:"));
    assert!(archive(&one).exists());
    eight.pack("four", &base).unwrap();
    own.drop_pack("one").unwrap();
    own.pack("three", &base).unwrap();
    scene.helper.packs().borrow_mut().budget.helper = 4;
    nine.pack("five", &base).unwrap();
    let crowded = error(ten.pack("six", &base).unwrap_err());
    assert!(crowded.starts_with("busy:"), "{crowded}");
    own.drop_pack("two").unwrap();
    own.drop_pack("three").unwrap();
    eight.drop_pack("four").unwrap();
    nine.drop_pack("five").unwrap();
    ten.pack("six", &base).unwrap();
    ten.drop_pack("six").unwrap();
    // As upstream's transfer contract: an unknown drop is already gone.
    own.drop_pack("two").unwrap();
    let long = "x".repeat(65);
    assert!(error(own.pack(&long, &base).unwrap_err()).starts_with("invalid_request:"));
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::metadata(&base).unwrap();
    let open = api::FilesUnpackOpenParams { strip_executable: false, transfer: long, target: base.as_os_str().as_encoded_bytes().to_vec(),
        policy: api::FilesPolicy::KEEP, names: vec![b"notes.txt".to_vec()], entries: 1, bytes: 0, kinds: vec![api::FilesKind::FILE],
        parent: api::FilesIdentity { device: metadata.dev(), inode: metadata.ino() }, replacements: Vec::new() };
    assert!(error(own.request::<commands::FilesUnpackOpen>(open).unwrap_err()).starts_with("invalid_request:"));
    let last = own.pack(&"x".repeat(64), &base).unwrap();
    own.drop_pack(&"x".repeat(64)).unwrap();
    assert!(!archive(&last).exists() && !archive(&two).exists());
}

#[test]
fn archive_bytes_are_accounted_per_connection_and_across_them() {
    if isolation::isolated() { return; }
    let mut scene = Scene::new("pack-bytes");
    let base = scene.source();
    let (mut own, mut eight) = (scene.client(), scene.client());
    let a = own.pack("a", &base).unwrap();
    let size = a.size;
    {
        let shared = scene.helper.packs();
        let mut packs = shared.borrow_mut();
        packs.budget.client_bytes = size;
        packs.budget.helper_bytes = size + size / 2;
    }
    let spent = error(own.pack("b", &base).unwrap_err());
    assert!(spent.starts_with("limit:") && spent.contains("budget"), "{spent}");
    let short = error(eight.pack("c", &base).unwrap_err());
    assert!(short.starts_with("limit:") && short.contains("budget"), "{short}");
    own.drop_pack("a").unwrap();
    let c = eight.pack("c", &base).unwrap();
    eight.drop_pack("c").unwrap();
    assert!(!archive(&a).exists() && !archive(&c).exists());
}

#[test]
fn a_kept_archive_goes_when_its_client_leaves_or_nobody_reads_it() {
    if isolation::isolated() { return; }
    let mut scene = Scene::new("pack-idle");
    let base = scene.source();
    let mut own = scene.client();
    let left = own.pack("left", &base).unwrap();
    let mut other = scene.client();
    other.close().unwrap();
    assert!(archive(&left).exists(), "another connection's departure ends nothing of this one");
    own.close().unwrap();
    assert!(!archive(&left).exists());
    let mut own = scene.client();
    own.pack("left", &base).unwrap();
    own.drop_pack("left").unwrap();
    scene.helper.packs().borrow_mut().budget.idle = 300;
    let idle = own.pack("idle", &base).unwrap();
    assert_eq!(own.files.packs.deadline(), Some(400));
    own.now = 101;
    assert_eq!(own.read(&idle.archive).unwrap(), std::fs::read(archive(&idle)).unwrap());
    assert_eq!(own.files.packs.deadline(), Some(401), "a read counts as use");
    own.now = 400;
    own.files.step(own.now, &[], &mut Out::default()).unwrap();
    assert!(archive(&idle).exists());
    own.now = 401;
    let until = Instant::now() + Duration::from_secs(10);
    while archive(&idle).exists() {
        assert!(Instant::now() < until, "idle copy was not removed");
        own.files.step(own.now, &[], &mut Out::default()).unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    let gone = error(own.read(&idle.archive).unwrap_err());
    assert!(gone.starts_with("limit:") && gone.contains("without a read"), "{gone}");
    let again = own.pack("idle", &base).unwrap();
    let other = own.pack("other", &base).unwrap();
    own.drop_pack("idle").unwrap();
    own.drop_pack("other").unwrap();
    assert!(!archive(&again).exists() && !archive(&other).exists());
}

/// Our worker queues requests before its next step; revoking one must free its admission and shared packing gate.
#[test]
fn a_cancelled_queued_pack_releases_its_budget() {
    if isolation::isolated() { return; }
    let mut scene = Scene::new("pack-cancel");
    let base = scene.source();
    let mut own = scene.client();
    let params = api::FilesPackParams { transfer: "cancelled".into(), base: base.as_os_str().as_encoded_bytes().to_vec(),
        paths: vec![base.join("notes.txt").into_os_string().into_encoded_bytes()], limit: 0 };
    let mut out = Out::default();
    own.call += 1;
    own.files.call(own.call, commands::FilesPack::ID, &params.encoded(), own.now, &mut out);
    assert!(own.files.cancel(own.call, own.now, &mut out));
    let next = own.pack("cancelled", &base).unwrap();
    own.drop_pack("cancelled").unwrap();
    assert!(!archive(&next).exists());
}

#[test]
fn a_refused_repeat_of_an_open_id_keeps_it_and_a_reused_connection_is_another_client() {
    if isolation::isolated() { return; }
    let mut scene = Scene::new("pack-owners");
    let base = scene.source();
    let mut own = scene.client();
    let first = own.files.packs.owner();
    let x = own.pack("x", &base).unwrap();
    assert!(error(own.pack("x", &base).unwrap_err()).starts_with("invalid_request:"));
    assert!(archive(&x).exists());
    own.close().unwrap();
    assert!(!archive(&x).exists(), "a refused repeat still leaves the original owned and released");
    let mut own = scene.client();
    let second = own.files.packs.owner();
    assert_ne!(second, first, "the next connection has its own serial, independent of host descriptor reuse");
    let y = own.pack("y", &base).unwrap();
    own.close().unwrap();
    assert!(!archive(&y).exists());
}

/// This owner has no retained-ID observer list: expired packs leave the shared physical ownership map itself.
/// Repeated expiry keeps only the newest copy while an open unpack remains owned until departure.
#[test]
fn a_client_never_dropping_its_packs_keeps_the_newest_and_never_forgets_an_open_unpack() {
    if isolation::isolated() { return; }
    let mut scene = Scene::new("pack-retained");
    let base = scene.source();
    let mut own = scene.client();
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::metadata(&base).unwrap();
    let open = own.request::<commands::FilesUnpackOpen>(api::FilesUnpackOpenParams { strip_executable: false,
        transfer: "u".into(), target: base.as_os_str().as_encoded_bytes().to_vec(), policy: api::FilesPolicy::KEEP,
        names: vec![b"notes.txt".to_vec()], entries: 1, bytes: 0, kinds: vec![api::FilesKind::FILE], parent: api::FilesIdentity { device: metadata.dev(), inode: metadata.ino() }, replacements: Vec::new(),
    }).unwrap();
    scene.helper.packs().borrow_mut().budget.idle = 1;
    let mut packed = Vec::new();
    for index in 0..40 {
        packed.push(own.pack(&format!("p{index}"), &base).unwrap());
        // This read completes after earlier idle removals on the same native worker.
        own.read(&packed.last().unwrap().archive).unwrap();
        assert!(packed[..packed.len()-1].iter().all(|p| !archive(p).exists()));
        own.now += 2;
    }
    let staging = PathBuf::from(std::ffi::OsString::from_vec(open.staging));
    assert!(staging.exists(), "an open unpack is never forgotten");
    assert!(archive(packed.last().unwrap()).exists() && !archive(&packed[0]).exists());
    own.close().unwrap();
    assert!(packed.iter().all(|p| !archive(p).exists()));
    assert!(!staging.exists());
}
