//! The `files` part (4) on route 0, this helper's own files (spec "Files stream"). files.open sends an open directory's
//! listing whole (files.listing; deep: each directory's below it too), then keeps it current through native System watches;
//! over UDP, its current listings as Ask state pieces, rebuilt by the parent's heard before the app sees them.
//! files.read fills the read cache (cache.rs) with a file, chunk by chunk with files.progress, and answers with the
//! cached copy's path, leased to the app until files.release (spec: "app releases file ... we can clean cache at this
//! point"). Native filesystem work returns generated Files values.
#[cfg_attr(not(feature = "local"), allow(unused_imports))]
use cache::{Cache, Open, Spec, Ticket, Writer};
#[cfg(not(feature = "local"))]
use crate::parts::Part;
#[cfg(feature = "local")]
use crate::parts::{Part, helper::Helper};
#[cfg_attr(not(feature = "local"), allow(unused_imports))]
use crate::surface::{Out, Peer};
#[cfg_attr(not(feature = "local"), allow(unused_imports))]
use messages::api::{self, Call, Outcome, commands, notify};
#[cfg_attr(not(feature = "local"), allow(unused_imports))]
use filestates::state::{Answer, Object, Recovery, Replica, Resend, State};
#[cfg(feature = "local")]
use filestates::state::{CHUNK, hash::{Hash, Tree, leaf}};
use std::collections::BTreeMap;
use std::os::fd::RawFd;
#[cfg(feature = "local")]
use std::{os::unix::ffi::{OsStrExt, OsStringExt}, path::{Path, PathBuf}};

#[cfg_attr(not(feature = "local"), allow(dead_code))]
mod cache;
#[path = "files/io.rs"] mod io;
#[path = "files/source.rs"] pub mod source;
use super::work;
#[cfg_attr(not(feature = "local"), allow(dead_code))]
#[path = "files/stream.rs"] mod stream;
#[cfg(feature = "local")]
#[path = "files/watch.rs"] mod watch;
#[cfg(feature = "local")]
#[path = "files/operations.rs"] mod operations;
#[cfg(feature = "local")]
#[path = "files/native.rs"] mod native;
#[cfg(feature = "local")]
pub(crate) use files_native::packs;
#[cfg(feature = "local")]
use crate::watch as observe;

const PART: u16 = commands::FilesOpen::PART;
/// The one app a link's cache leases to.
const APP: u64 = 0;
/// Keep the old bounded 1 MiB I/O window, rounded up to whole state chunks.
#[cfg(feature = "local")]
const WINDOW: u64 = (1usize << 20).div_ceil(CHUNK) as u64 * CHUNK as u64;

/// An open object: its directory, whether every directory below it is open too, the app's call waiting for its first
/// listing, and the listings sent for it, by the names below it.
#[cfg(feature = "local")]
struct Opened {
    path: PathBuf,
    deep: bool,
    serial: u64,
    answer: Option<u64>,
    sent: BTreeMap<Vec<Vec<u8>>, api::FilesListingUpdate>,
    state: State,
    resend: Resend,
    watch: watch::Watch,
}

#[cfg(feature = "local")]
impl Opened {
    fn send(&mut self, piece: filestates::state::Notify, now: u64, out: &mut Out) {
        out.timing.resend(&mut self.resend);
        self.resend.sent(&piece, now);
        out.notify(0, &api::Notify::Files(filestates::carry(piece)));
    }
}

/// One host object's listing state. Replies follow arrivals; whole SSH listings pass as they are. Its recovery calls
/// open (at most `relay::RECOVERIES`), and the newest reply waiting for one's answer.
struct Incoming {
    key: api::FilesOpenParams,
    replica: Replica,
    sent: BTreeMap<Vec<Vec<u8>>, api::FilesListingUpdate>,
    pending: usize,
    queued: Option<filestates::state::Command>,
}

/// The most entries, and encoded bytes, one listing carries (a directory of a few hundred thousand entries made
/// one notification past the envelope limit, and the app ends its link on it). Past either it is `truncated`: its first
/// entries by name.
pub(crate) const ENTRIES: usize = 100_000;
const LISTING: usize = 4 << 20;

/// `listing` within `ENTRIES` and `LISTING`, and whether it was cut to fit.
fn bounded(mut listing: api::FilesListing) -> (api::FilesListing, bool) {
    let mut size = 0usize;
    let keep = listing.entries.iter().take(ENTRIES).position(|entry| { size += entry.encoded().len() + 8; size > LISTING })
        .unwrap_or(listing.entries.len().min(ENTRIES));
    let truncated = keep < listing.entries.len();
    listing.entries.truncate(keep);
    (listing, truncated)
}

/// What a host says of its files, checked once where it enters (parts/ssh.rs `hosted_notify`; the receiver for
/// listings its pieces complete): a listing within `ENTRIES` and `LISTING`, sizes within a signed 64-bit size,
/// progress within its count, versions below pty's `POSITION`. Err: why the host's route ends.
pub(crate) fn hosted(notify: &notify::Files) -> Result<(), String> {
    let version = |version: u64| if version < super::pty::POSITION { Ok(()) } else { Err(format!("version {version} is out of range")) };
    match notify {
        notify::Files::Listing(update) => hosted_listing(update),
        notify::Files::Progress(p) if p.held > p.count || p.count >= super::pty::POSITION => Err("progress is past its count".into()),
        notify::Files::Root(r) => {
            version(r.version)?;
            if r.count > stream::SIZE.div_ceil(filestates::state::CHUNK as u64) { return Err("chunk count is out of range".into()) }
            Ok(())
        }
        notify::Files::Chunk(c) => {
            if c.data.len() > filestates::state::CHUNK || c.index >= stream::SIZE.div_ceil(filestates::state::CHUNK as u64) {
                return Err("chunk is out of range".into());
            }
            Ok(())
        }
        notify::Files::Gone(g) => version(g.version),
        _ => Ok(()),
    }
}

/// The longest name a directory entry has, bytes: macOS's `struct dirent` holds 1024 (`d_name`, MAXPATHLEN: an APFS name
/// of 255 characters takes up to 765 bytes), Linux 255 (NAME_MAX).
const NAME: usize = 1024;

fn hosted_listing(update: &api::FilesListingUpdate) -> Result<(), String> {
    let entries = &update.listing.entries;
    if entries.len() > ENTRIES || entries.iter().map(|entry| entry.encoded().len() + 8).sum::<usize>() > LISTING { return Err("a listing is larger than any a helper sends".into()) }
    if entries.iter().any(|entry| entry.size > i64::MAX as u64) { return Err("an entry's size is out of range".into()) }
    // One path component, as a directory read gives it: no `/` or NUL, never `.` or `..` (read_dir skips them),
    // at most NAME bytes.
    if entries.iter().any(|entry| entry.name.is_empty() || entry.name.len() > NAME || entry.name.contains(&b'/') || entry.name.contains(&0)
        || entry.name == b"." || entry.name == b"..") { return Err("an entry's name is not one path component".into()) }
    Ok(())
}

/// A read filling the cache: the app's call and object, native file, one bounded window, typed revision, writer and
/// the state tree's leaves. Each later window is guarded by the first one's revision.
#[cfg(feature = "local")]
struct Reading {
    call: u64,
    object: u32,
    path: PathBuf,
    bytes: Vec<u8>,
    writer: Option<Writer>,
    hash: Vec<Hash>,
    next: u64,
    offset: u64,
    length: Option<u64>,
    revision: Option<api::FilesRevision>,
}

/// What a typed filesystem call is for.
#[cfg(feature = "local")]
enum Asked {
    List { object: u32, serial: u64, below: Vec<Vec<u8>>, token: u64 },
    Read(Reading),
    Source { call: u64, params: api::FilesReadParams },
}

pub struct Files {
    closing: bool,
    closed:bool,
    close_error:Option<std::io::Error>,
    #[cfg(feature = "local")]
    native: native::Native,
    #[cfg(feature = "local")]
    packs: packs::Client,
    #[cfg(feature = "local")]
    observer: observe::Shared,
    #[cfg(feature = "local")]
    cache: Cache,
    #[cfg(feature = "local")]
    opened: BTreeMap<u32, Opened>,
    #[cfg(feature = "local")]
    serial: u64,
    #[cfg(feature = "local")]
    asked: BTreeMap<u64, Asked>,
    /// In-flight generated filesystem operations.
    #[cfg(feature = "local")]
    operations: BTreeMap<u64, (u64, u16)>,
    #[cfg(feature = "local")]
    leases: BTreeMap<Vec<u8>, Vec<u64>>,
    hosts: BTreeMap<(u64, u32), Incoming>,
    probes: BTreeMap<(u64, u64), u32>,
    stream: stream::Stream,
    /// The connection's helper, its client and its image views (pty.rs `Images`): what a read of an image a view shows
    /// (files.read's blob source) is checked against.
    #[cfg(feature = "local")]
    helper: Helper,
    #[cfg(feature = "local")]
    viewer: Option<(std::rc::Rc<super::mux::Client>, super::pty::Images)>,
    /// Its reads of images, by object, while they send; the local copies of images made for the app, by path.
    #[cfg(feature = "local")]
    images: BTreeMap<u32, api::FilesBlobSource>,
    #[cfg(feature = "local")]
    copies: std::collections::BTreeSet<Vec<u8>>,
}

#[cfg(feature = "local")]
fn path(below: &[Vec<u8>], top: &Path) -> PathBuf {
    below.iter().fold(top.to_path_buf(), |path, name| path.join(std::ffi::OsStr::from_bytes(name)))
}

/// The read cache's directory, beside the helpers' own (spec "helper interfaces": "`~/.dispatch`"). In an iPhone app HOME
/// is its container, whose top a device lets nobody write (a simulator does): there it is in the container's caches.
pub fn root() -> std::io::Result<std::path::PathBuf> {
    #[cfg(feature = "frames")]
    if std::env::var_os("DISPATCH_TEST_CAPTURE").as_deref() == Some(std::ffi::OsStr::new("1")) {
        if let Some(pattern) = crate::surface::pattern() {
            return Cache::fixture(std::path::Path::new("/tmp"), std::path::Path::new(&pattern));
        }
    }
    let folder = if cfg!(target_os = "ios") { "Library/Caches/dispatch-helper" } else { ".dispatch/cache" };
    Ok(crate::home_variable().map_or_else(|| std::path::PathBuf::from("."), std::path::PathBuf::from).join(folder))
}

#[cfg(feature = "local")]
impl Files {
    /// Its cache in `root` (`root()` on the link).
    pub fn new(helper: Helper, root: &std::path::Path) -> std::io::Result<Self> {
        Self::with(helper, root, std::sync::Arc::new(source::Native::default()))
    }

    pub fn with(helper: Helper, root: &std::path::Path, io: std::sync::Arc<dyn source::Io>) -> std::io::Result<Self> {
        // Limit 0: a released copy goes at the next clean (spec: "we can clean cache at this point").
        let id = helper.native().borrow_mut().source();
        let stream = stream::Stream::with(root,io.clone(),helper.tape(),format!("files/{id}/stream/worker"))?;
        let native = native::Native::new(helper.tape(),format!("files/{id}/native"),helper.access(),super::chat::attachments::root(&helper.storage()))?;
        let observer = observe::Observer::new(helper.tape(),format!("files/{id}/watch"))?;
        Ok(Self { closing:false,closed:false,close_error:None, native, packs:packs::Client::new(id,helper.packs()), observer, cache: Cache::open(root, 0, io)?, opened: BTreeMap::new(), serial: 0, asked: BTreeMap::new(), operations:BTreeMap::new(), leases: BTreeMap::new(), hosts: BTreeMap::new(), probes: BTreeMap::new(), stream, helper, viewer: None, images: BTreeMap::new(), copies: Default::default() })
    }

    /// Reads of images `client`'s views show (`images`: its pty part's).
    pub(crate) fn viewing(mut self, client: std::rc::Rc<super::mux::Client>, images: super::pty::Images) -> Self {
        self.viewer = Some((client, images));
        self
    }

    /// The bytes of the image `source` names: one its view's pane holds, while the view is this connection's, open, its
    /// app shows images and the client may still see that pane. Never another view's, a clipboard's or a file.
    fn image(&self, source: &api::FilesBlobSource) -> Option<std::sync::Arc<[u8]>> {
        let (client, images) = self.viewer.as_ref()?;
        let hash: &[u8; 32] = source.hash.as_slice().try_into().ok()?;
        let pane = *images.borrow().get(&source.view)?;
        let owner = self.helper.native();
        let native = owner.borrow();
        if !client.allows(&self.helper, &native, pane) { return None }
        native.panes.get(&pane)?.term.image(hash)
    }

    /// An image read for the app itself (a view of this helper's own terminal): its window copied into the cache, the
    /// copy's path leased to the app as a file read's is.
    fn copy(&mut self, call: u64, p: &api::FilesReadParams, bytes: &[u8], out: &mut Out) -> Result<(), String> {
        let start = usize::try_from(p.offset).unwrap_or(usize::MAX).min(bytes.len());
        let bytes = &bytes[start..start + (bytes.len() - start).min(usize::try_from(p.length.unwrap_or(u64::MAX)).unwrap_or(usize::MAX))];
        let spec = Spec { digest: None, host: String::new(), path: stream::named(p), revision: [(start as u64).to_le_bytes(), (bytes.len() as u64).to_le_bytes()].concat(), length: bytes.len() as u64 };
        let ticket = match self.cache.begin(APP, spec).map_err(|e| e.to_string())? {
            Open::Ready(ticket) => ticket,
            Open::Pending(mut writer) => {
                let mut hash = Vec::new();
                for (index, chunk) in bytes.chunks(CHUNK).enumerate() {
                    writer.put(index as u64, chunk).map_err(|e| e.to_string())?;
                    hash.push(leaf(chunk));
                }
                self.cache.finish(writer, Tree::new(hash).root()).map_err(|e| e.to_string())?
            }
        };
        let _ = self.cache.clean();
        let path = ticket.path.into_os_string().into_encoded_bytes();
        self.leases.entry(path.clone()).or_default().push(ticket.id);
        self.copies.insert(path.clone());
        let mut result = Vec::new();
        commands::FilesRead::write_result(&api::FilesReadResult { path, ..Default::default() }, &mut result);
        out.result(0, call, Outcome::Ok(result));
        Ok(())
    }

    fn list(&mut self, object: u32, below: Vec<Vec<u8>>) -> Result<(), String> {
        let open = self.opened.get_mut(&object).unwrap();
        let path = path(&below, &open.path);
        if !open.watch.begin(&below,std::path::Path::new(&path)).map_err(|e|e.to_string())? { return Ok(()) }
        let call = self.native.run(native::Request::List(path));
        self.asked.insert(call, Asked::List { object, serial: open.serial, token:open.watch.token(&below).unwrap(), below });
        Ok(())
    }

    /// A listing the part reads again on its own: one that cannot start (its directory cannot be watched) ends alone; its
    /// parent's next listing says what is there.
    fn relist(&mut self, object: u32, below: Vec<Vec<u8>>) {
        if let Err(why) = self.list(object, below) { note!("dispatch-helper: a files listing ended: {why}"); }
    }

    /// The next window of a read (at the first window's revision once it has one).
    fn window(&mut self, read: Reading, now: u64) -> Result<(), String> {
        self.packs.touch(&read.path,now);
        let at = read.next.checked_mul(WINDOW).ok_or("file offset overflow")?;
        let offset = read.offset.checked_add(at).ok_or("file offset overflow")?;
        let length = read.length.map_or(WINDOW,|length|length.saturating_sub(at).min(WINDOW));
        let call = self.native.run(native::Request::Read { path:read.path.clone(), offset, length, revision:read.revision.clone() });
        self.asked.insert(call, Asked::Read(read));
        Ok(())
    }

    fn event(&mut self, event: native::Event, now: u64, out: &mut Out) -> std::io::Result<()> {
        let (call, result) = (event.call, event.result);
        match &result {
            Ok(native::Answer::Operation(bytes)) => self.packs.completed(call,Ok(bytes),now),
            Err(error) => self.packs.completed(call,Err(error),now),
            _ => {}
        }
        if let Some((call,_)) = self.operations.remove(&call) {
            match result { Ok(native::Answer::Operation(bytes)) => out.result(0,call,Outcome::Ok(bytes)), Err(why) => out.error(0,call,why), _ => unreachable!("operation returns its generated result") }
            return Ok(());
        }
        let Some(asked) = self.asked.remove(&call) else { return Ok(()) };
        match asked {
            Asked::List { object, serial, below, token } => {
                let Some(open) = self.opened.get_mut(&object).filter(|open| open.serial == serial && open.watch.token(&below) == Some(token)) else { return Ok(()) };
                let answer = below.is_empty().then(|| open.answer.take()).flatten();
                let update = result.and_then(|answer| {
                    let native::Answer::List(listed) = answer else { unreachable!("a list call returns a listing") };
                    let (listing, truncated) = bounded(listed);
                    Ok(api::FilesListingUpdate { object, below:below.clone(), listing, truncated })
                });
                let update = match update {
                    Ok(update) => update,
                    // A directory below that went since its parent listed it: its parent's next listing says so.
                    Err(why) => {
                        open.watch.finish(&below,std::path::Path::new(&path(&below,&open.path)),None);
                        if let Some(call) = answer { out.error(0,call,why); }
                        return Ok(());
                    }
                };
                open.watch.finish(&below,std::path::Path::new(&path(&below,&open.path)),Some(&update.listing));
                let directories: Vec<Vec<u8>> = update.listing.entries.iter().filter(|e| e.kind == api::FilesKind::DIRECTORY).map(|e| e.name.clone()).collect();
                // A changed parent no longer keeps listings of directories it removed.
                open.sent.retain(|path, _| !path.starts_with(&below) || path.len() <= below.len() || directories.contains(&path[below.len()]));
                if open.sent.get(&below) != Some(&update) {
                    if out.peer != Peer::Udp { out.notify(0, &api::Notify::Files(notify::Files::Listing(update.clone()))); }
                    open.sent.insert(below.clone(), update);
                }
                if out.peer == Peer::Udp {
                    let value = api::FilesListings { key: api::FilesOpenParams { object, path: open.path.as_os_str().as_bytes().to_vec(), deep: open.deep }, listings: open.sent.values().cloned().collect() }.encoded();
                    let mut pieces = open.state.send(object, &value, Recovery::Ask);
                    // An explicit unchanged reopen still answers with its root: no receiver timer repairs a lost push.
                    if pieces.is_empty() && answer.is_some() { pieces.push(open.state.announce(object)); }
                    for piece in pieces { open.send(piece, now, out); }
                    self.serial = self.serial.max(open.state.version());
                }
                if let Some(call) = answer { out.result(0, call, Outcome::Ok(Vec::new())) }
                if open.deep {
                    let missing = directories.into_iter().map(|name|[below.as_slice(),std::slice::from_ref(&name)].concat()).filter(|key|open.watch.token(key).is_none()).collect::<Vec<_>>();
                    for key in missing { self.relist(object,key); }
                }
            }
            Asked::Read(mut read) => {
                let result = result.map(|answer| { let native::Answer::Read(metadata,bytes) = answer else { unreachable!("read returns bytes and metadata") }; read.bytes=bytes;metadata });
                self.fill(read,result,now,out);
            }
            Asked::Source { call, params } => {
                match result.map(|answer| { let native::Answer::Read(metadata,_) = answer else { unreachable!("source returns metadata") }; metadata }) {
                    Ok(revision) => self.stream.source(call,params,revision),
                    Err(why) => { let why=self.packs.read_error(Path::new(std::ffi::OsStr::from_bytes(&params.path)),why); self.stream.reject(call,&why,out); }
                }
            }
        }
        Ok(())
    }

    /// A read's window came: the first begins the cache entry (a copy at that revision done already answers at once);
    /// each goes in, verified, with the read's progress; the last finishes it.
    fn fill(&mut self, mut read: Reading, result: Result<api::FilesRevision, String>, now: u64, out: &mut Out) {
        let result = result.map_err(|error|self.packs.read_error(&read.path,error));
        let step = (|| -> Result<Option<Ticket>, String> {
            let metadata = result?;
            let bytes = std::mem::take(&mut read.bytes);
            if read.writer.is_none() {
                let length = metadata.size.saturating_sub(read.offset).min(read.length.unwrap_or(u64::MAX));
                let revision = metadata;
                let identity = [revision.encoded(),read.offset.to_le_bytes().to_vec(),length.to_le_bytes().to_vec()].concat();
                read.revision = Some(revision);
                let spec = Spec { digest: None, host: String::new(), path: read.path.as_os_str().as_bytes().to_vec(), revision:identity, length };
                match self.cache.begin(APP, spec).map_err(|e| e.to_string())? {
                    Open::Ready(ticket) => return Ok(Some(ticket)),
                    Open::Pending(writer) => read.writer = Some(writer),
                }
            }
            let writer = read.writer.as_mut().expect("a read past its first window has a writer");
            let count = writer.count();
            if read.hash.len() < count as usize {
                if bytes.is_empty() || bytes.len() as u64 > WINDOW { return Err("a read window has the wrong length".into()); }
                for chunk in bytes.chunks(CHUNK) {
                    writer.put(read.hash.len() as u64, chunk).map_err(|e| e.to_string())?;
                    read.hash.push(leaf(chunk));
                }
                read.next += 1;
                out.notify(0, &api::Notify::Files(notify::Files::Progress(api::FilesProgress { object: read.object, held: read.hash.len() as u64, count })));
            }
            if read.hash.len() < count as usize { return Ok(None) }
            let hash = Tree::new(std::mem::take(&mut read.hash)).root();
            self.cache.finish(read.writer.take().expect("a read's writer"), hash).map(Some).map_err(|e| e.to_string())
        })();
        match step {
            Ok(Some(ticket)) => {
                let _ = self.cache.clean();
                let path = ticket.path.into_os_string().into_encoded_bytes();
                self.leases.entry(path.clone()).or_default().push(ticket.id);
                let mut bytes = Vec::new();
                commands::FilesRead::write_result(&api::FilesReadResult { path, revision:read.revision, ..Default::default() }, &mut bytes);
                out.result(0, read.call, Outcome::Ok(bytes));
            }
            Ok(None) => {
                let call = read.call;
                if let Err(why) = self.window(read,now) { out.error(0, call, why) }
            }
            Err(why) => out.error(0, read.call, why),
        }
    }

    fn command(&mut self, call: u64, command: u16, params: &[u8], now: u64, out: &mut Out) -> Result<(), String> {
        if self.operation(call,command,params)? { return Ok(()) }
        if [commands::FilesHave::ID, commands::FilesGetHashes::ID, commands::FilesCancel::ID].contains(&command) {
            let Some(api::Command::Files(command)) = api::Command::read(PART, command, params) else { return Err("files state params do not read".into()) };
            let request = filestates::requested(command).expect("a files recovery command");
            let object = request.object();
            if self.stream.answer(&request,now,out) { return Ok(out.result(0,call,Outcome::Ok(Vec::new()))) }
            let pieces = match self.opened.get_mut(&object) {
                Some(open) => {
                    if matches!(request, filestates::state::Command::Cancel(_)) { open.resend = Resend::default(); Vec::new() }
                    else if open.state.len() == 0 || { out.timing.resend(&mut open.resend); !open.resend.heard(&request,now) } { Vec::new() }
                    else { match open.state.answer(&request) {
                        Answer::Reply(piece) => vec![piece],
                        Answer::Stream(runs) if !runs.is_empty() => open.state.push(object, &runs),
                        Answer::Stream(_) => Vec::new(),
                    } }
                },
                None => {
                    self.serial += 1;
                    vec![filestates::state::Notify::Gone(api::StateGone { object, version: self.serial })]
                }
            };
            for piece in pieces {
                if let Some(open) = self.opened.get_mut(&object) { open.send(piece,now,out); }
                else { out.notify(0, &api::Notify::Files(filestates::carry(piece))); }
            }
            return Ok(out.result(0, call, Outcome::Ok(Vec::new())));
        }
        match command {
            commands::FilesOpen::ID => {
                let p = api::FilesOpenParams::decode(params).ok_or("files.open params do not read")?;
                if self.stream.active(p.object) { return Err("object is in use by a file read".into()) }
                let path = PathBuf::from(std::ffi::OsString::from_vec(p.path));
                self.serial += 1;
                let (mut sent, state, resend, mut watch) = self.opened.remove(&p.object).filter(|open| open.path == path).map(|open| (open.sent, open.state, open.resend, open.watch)).unwrap_or_else(|| (BTreeMap::new(), State::new(self.serial, &[]), Resend::default(), watch::Watch::new(self.observer.clone(), self.helper.home())));
                if !p.deep { sent.retain(|below, _| below.is_empty()); }
                watch.reopen(p.deep);
                self.opened.insert(p.object, Opened { path, deep: p.deep, serial: self.serial, answer: Some(call), sent, state, resend, watch });
                self.list(p.object, Vec::new())
            }
            commands::FilesClose::ID => {
                let p = api::FilesCloseParams::decode(params).ok_or("files.close params do not read")?;
                let streaming = self.stream.active(p.object);
                self.stream.stop(p.object,out);
                self.opened.remove(&p.object);
                self.serial += 1;
                if out.peer == Peer::Udp || streaming { out.notify(0, &api::Notify::Files(notify::Files::Gone(api::StateGone { object: p.object, version: self.serial }))); }
                Ok(out.result(0, call, Outcome::Ok(Vec::new())))
            }
            commands::FilesRead::ID => {
                let p = api::FilesReadParams::decode(params).ok_or("files.read params do not read")?;
                if let Some(source) = p.blob.clone() {
                    if !p.path.is_empty() || p.revision.is_some() { return Err("invalid_request: an image read has no path and no revision".into()) }
                    let bytes = self.image(&source).ok_or("permission_denied: no image view of this connection shows that image")?;
                    if self.opened.contains_key(&p.object) { return Err("file read object is already an open directory".into()) }
                    if out.peer == Peer::App { return self.copy(call, &p, &bytes, out) }
                    self.serial += 1;
                    self.stream.start(call, p.object, self.serial, out);
                    self.images.insert(p.object, source);
                    self.stream.blob(call, p, bytes);
                    return Ok(());
                }
                self.packs.touch(Path::new(std::ffi::OsStr::from_bytes(&p.path)),now);
                if out.peer != Peer::App {
                    if self.opened.contains_key(&p.object) { return Err("file read object is already an open directory".into()) }
                    let path = PathBuf::from(std::ffi::OsString::from_vec(p.path.clone()));
                    let old = self.native.run(native::Request::Read { path, offset:p.offset, length:0, revision:p.revision.clone() });
                    self.serial += 1;
                    self.stream.start(call,p.object,self.serial,out);
                    self.asked.insert(old,Asked::Source { call,params:p });
                    return Ok(());
                }
                self.window(Reading { call, object: p.object, path: PathBuf::from(std::ffi::OsString::from_vec(p.path)), bytes:Vec::new(), writer: None, hash: Vec::new(), next: 0, offset:p.offset,length:p.length,revision:p.revision },now)
            }
            commands::FilesRelease::ID => {
                let p = api::FilesReleaseParams::decode(params).ok_or("files.release params do not read")?;
                if self.stream.release(&p,0,call,out) { return Ok(()) }
                if let Some(leases) = self.leases.get_mut(&p.path) {
                    if let Some(lease) = leases.pop() { self.cache.release(APP, lease); }
                    if leases.is_empty() { self.leases.remove(&p.path); self.copies.remove(&p.path); }
                }
                let _ = self.cache.clean();
                Ok(out.result(0, call, Outcome::Ok(Vec::new())))
            }
            _ => Ok(out.result(0, call, Outcome::Unsupported)),
        }
    }
}

/// Without local processes: the hosts' listings and reads, into its cache in `root`.
#[cfg(not(feature = "local"))]
impl Files {
    pub fn new(root: &std::path::Path) -> std::io::Result<Self> {
        Self::with(root, std::sync::Arc::new(source::Native::default()))
    }

    pub fn with(root: &std::path::Path, io: std::sync::Arc<dyn source::Io>) -> std::io::Result<Self> {
        Self::observed(root, io, Default::default())
    }

    pub(super) fn observed(root: &std::path::Path, io: std::sync::Arc<dyn source::Io>, tape: crate::tape::Tape) -> std::io::Result<Self> {
        let stream = stream::Stream::with(root, io, tape, "files/stream/worker".into())?;
        Ok(Self { closing:false,closed:false,close_error:None, hosts: BTreeMap::new(), probes: BTreeMap::new(), stream })
    }
}

impl Part for Files {
    #[cfg(feature = "local")]
    fn objects(&self) -> usize { self.opened.len() }
    #[cfg(feature = "local")]
    fn new_object(&self, command: u16, params: &[u8]) -> bool {
        command == commands::FilesOpen::ID && api::FilesOpenParams::decode(params)
            .is_some_and(|p| !self.opened.contains_key(&p.object))
    }
    fn clock(&mut self, now: u64) -> Option<u64> {
        if self.closed {return None}
        #[cfg(feature = "local")]
        return self.deadline(now);
        #[cfg(not(feature = "local"))]
        self.stream.deadline(now)
    }
    fn id(&self) -> u16 {
        PART
    }

    /// An image read of a view this connection has (and its recovery, cancel and release) needs no files grant: the view's.
    #[cfg(feature = "local")]
    fn owns_terminal(&self, id: u16, params: &[u8]) -> bool {
        use api::command::Files as C;
        let object = match api::Command::read(PART, id, params) {
            Some(api::Command::Files(C::Read(p))) => return p.path.is_empty() && p.revision.is_none()
                && !self.opened.contains_key(&p.object) && !self.stream.active(p.object)
                && p.blob.as_ref().is_some_and(|source| self.image(source).is_some()),
            Some(api::Command::Files(C::Release(p))) => return self.images.keys().any(|&object| self.stream.leases(object, &p)) || p.lease.is_none() && self.copies.contains(&p.path),
            Some(api::Command::Files(C::Have(p))) => p.object,
            Some(api::Command::Files(C::GetHashes(p))) => p.object,
            Some(api::Command::Files(C::Cancel(p))) => p.object,
            _ => return false,
        };
        self.images.get(&object).is_some_and(|source| self.image(source).is_some())
    }

    #[cfg(feature = "local")]
    fn reduce(&mut self, _call: u64, removed: &[String], _phase: super::Reduction, _now: u64, out: &mut Out) -> std::io::Result<bool> {
        let file_revoked = removed.iter().any(|c| c == api::permission_capability_names::FILE_TEXT);
        let agent_revoked = removed.iter().any(|c| c == api::permission_capability_names::AGENT_INSPECT);
        if !file_revoked && !agent_revoked { return Ok(true); }
        let attachments = super::chat::attachments::root(&self.helper.storage());
        let is_attachment = |path: &[u8]| std::str::from_utf8(path).is_ok_and(|p| super::chat::attachments::stored(&attachments, p).is_some());
        if file_revoked {
            let objects: Vec<u32> = self.opened.keys().copied().collect();
            for object in objects {
                self.opened.remove(&object);
                out.objects.remove(&(PART, object));
            }
        }
        let images = &self.images;
        let mut revoked = Vec::new();
        self.stream.stop_matching(|object, path| {
            if images.contains_key(&object) { return false; }
            let attachment = is_attachment(path);
            let revoke = (file_revoked && !attachment) || (agent_revoked && attachment);
            if revoke { revoked.push(object); }
            revoke
        }, out);
        for object in revoked { out.objects.remove(&(PART, object)); }
        Ok(true)
    }

    #[cfg(feature = "local")]
    fn call(&mut self, call: u64, command: u16, params: &[u8], now: u64, out: &mut Out) {
        if let Err(why) = self.command(call, command, params, now, out) { out.error(0, call, why) }
    }

    #[cfg(feature = "local")]
    fn cancel(&mut self, call: u64, now: u64, out: &mut Out) -> bool {
        let Some(at) = self.asked.iter().find(|(_, a)| matches!(a, Asked::Read(r) if r.call == call) || matches!(a,Asked::Source { call:c,.. } if *c == call)).map(|(at, _)| *at) else {
            if let Some(at) = self.operations.iter().find(|(_, (own,_))| *own == call).map(|(&at,_)|at) {
                self.operations.remove(&at);if self.native.cancel(at){self.packs.cancelled(at,now);}

                out.error(0,call,"cancelled");
                return true;
            }
            return self.stream.reject(call,"cancelled",out);
        };
        let source = matches!(self.asked.remove(&at),Some(Asked::Source { .. }));self.native.cancel(at);

        if source { self.stream.reject(call,"cancelled",out); } else { out.error(0,call,"cancelled"); }
        true
    }

    /// Observe opens/closes on hosts before ssh relays them. The app still chooses the object's id and key.
    fn relay(&mut self, envelope: api::Envelope, now: u64, out: &mut Out) -> Option<api::Envelope> {
        let envelope = self.stream.relay(envelope,now,out)?;
        if let api::Envelope::Call(c) = &envelope && c.route != 0 && c.part == PART && c.call < crate::relay::RESERVED {
            if c.command == commands::FilesOpen::ID && let Some(key) = api::FilesOpenParams::decode(&c.params) {
                let old = self.hosts.remove(&(c.route, key.object));
                let sent = old.as_ref().filter(|h| h.key == key).map(|h| h.sent.clone()).unwrap_or_default();
                let replica = old.map(|h| h.replica).unwrap_or_default();
                self.probes.retain(|(route, _), object| (*route, *object) != (c.route, key.object));
                self.hosts.insert((c.route, key.object), Incoming { key, replica, sent, pending: 0, queued: None });
            }
            if c.command == commands::FilesClose::ID && let Some(p) = api::FilesCloseParams::decode(&c.params) {
                self.hosts.remove(&(c.route, p.object));
                self.probes.retain(|(route, _), object| (*route, *object) != (c.route, p.object));
            }
        }
        Some(envelope)
    }

    fn heard(&mut self, route: u64, envelope: api::Envelope, now: u64, out: &mut Out) -> Vec<api::Envelope> {
        if self.stream.heard(route,&envelope,now,out) { return Vec::new() }
        if let api::Envelope::Result(r) = &envelope && let Some(object) = self.probes.remove(&(route, r.call)) {
            if !matches!(r.outcome, Outcome::Ok(_)) {
                self.hosts.remove(&(route, object));
                self.probes.retain(|(r, _), o| (*r, *o) != (route, object));
            } else if let Some(host) = self.hosts.get_mut(&(route, object)) {
                host.pending = host.pending.saturating_sub(1);
                if let Some(request) = host.queued.take() {
                    let request = api::Command::Files(filestates::request(request));
                    let (part, command) = request.id();
                    let call = out.call(route, part, command, request.encoded());
                    host.pending += 1;
                    self.probes.insert((route, call), object);
                }
            }
            return Vec::new();
        }
        // The object closed or changed key since its recovery call; the reply is still internal.
        if matches!(&envelope, api::Envelope::Result(r) if r.call >= crate::relay::RESERVED) { return Vec::new(); }
        let api::Envelope::Notify(n) = &envelope else { return vec![envelope] };
        let Some(api::Notify::Files(value)) = api::Notify::read(n.part, n.notify, &n.data) else { return vec![envelope] };
        let piece = match filestates::carried(value) {
            Ok(piece) => piece,
            Err(notify::Files::Listing(_)) => return vec![envelope],
            Err(_) => return vec![envelope],
        };
        let object = piece.object();
        let Some(host) = self.hosts.get_mut(&(route, object)) else { return Vec::new() };
        let complete = host.replica.apply(piece);
        if let Some(request) = host.replica.reply(object) {
            if host.pending >= crate::relay::RECOVERIES { host.queued = Some(request); } else {
                let request = api::Command::Files(filestates::request(request));
                let (part, command) = request.id();
                let call = out.call(route, part, command, request.encoded());
                host.pending += 1;
                self.probes.insert((route, call), object);
            }
        }
        // Gone can arrive after a re-open. Keep its version until the sender announces the current key.
        if host.replica.gone() { return Vec::new(); }
        if !complete { return Vec::new(); }
        // A host's word: bytes its root vouches for that are no value of this part are shown to nobody (never a panic
        // of this helper: its local panes and its other hosts are on it).
        let Some(value) = api::FilesListings::decode(&host.replica.state().expect("a complete listing state").bytes()) else { return Vec::new() };
        // An unseen late root may be newer than the last one heard, but belong to the key since replaced.
        if value.key != host.key { return Vec::new(); }
        if let Some(why) = value.listings.iter().find_map(|update| hosted_listing(update).err()) {
            out.fault(route, format!("the host's listing: {why}"));
            return Vec::new();
        }
        let mut sent = BTreeMap::new();
        let mut delivered = Out::default();
        for update in value.listings {
            if update.object != object || sent.contains_key(&update.below) { return Vec::new() }
            if host.sent.get(&update.below) != Some(&update) { delivered.notify(route, &api::Notify::Files(notify::Files::Listing(update.clone()))); }
            sent.insert(update.below.clone(), update);
        }
        host.sent = sent;
        delivered.envelopes
    }

    #[cfg(feature = "local")]
    fn descriptors(&mut self) -> Vec<(crate::io::Descriptor, bool,bool)> {
        if self.closed {return Vec::new()}
        let mut descriptors=Vec::new();
        descriptors.extend(self.native.descriptor());
        if !self.closing{descriptors.extend(self.observer.borrow().descriptor());}
        descriptors.extend(self.stream.descriptor());
        descriptors.into_iter().map(|(fd,write)|(fd,true,write)).collect()
    }

    #[cfg(feature = "local")]
    fn deadline(&self, now: u64) -> Option<u64> {
        self.opened.values().filter_map(|o| o.resend.deadline()).chain(self.stream.deadline(now)).chain(self.native.pending().then_some(now)).chain(self.packs.deadline()).min()
    }

    /// Without local processes: the hosts' reads only.
    #[cfg(not(feature = "local"))]
    fn descriptors(&mut self)->Vec<(crate::io::Descriptor,bool,bool)>{ self.stream.descriptor().into_iter().map(|(fd,write)|(fd,true,write)).collect() }

    #[cfg(not(feature = "local"))]
    fn deadline(&self, now: u64) -> Option<u64> {
        self.stream.deadline(now)
    }

    fn step(&mut self, now: u64, _ready: &[(bool, bool)], out: &mut Out) -> std::io::Result<()> {
        if self.closed {return Ok(())}
        if self.closing { self.close(super::Close::End,now,out)?;return Ok(()) }
        self.stream.timing(&out.timing);
        #[cfg(feature = "local")]
        {
            // An image read ends with its send; one whose view no longer shows images (closed, turned off, no longer the
            // client's) ends now, as a closed read does.
            self.images.retain(|&object, _| self.stream.active(object));
            let revoked: Vec<u32> = self.images.iter().filter(|(_, source)| self.image(source).is_none()).map(|(&object, _)| object).collect();
            for object in revoked {
                self.images.remove(&object);
                self.stream.stop(object, out);
                self.serial += 1;
                out.notify(0, &api::Notify::Files(notify::Files::Gone(api::StateGone { object, version: self.serial })));
                out.objects.remove(&(PART, object));
            }
            let changed = self.observer.borrow_mut().changed()?;
            for open in self.opened.values_mut() { open.watch.invalidate(&changed); }
            for event in self.native.drain()? { self.event(event, now, out)?; }
            for transfer in self.packs.expire(now) {
                let id=self.native.run(native::Request::Operation(api::command::Files::PackDrop(api::FilesTransferParams {transfer:transfer.clone()}),u64::MAX));
                self.packs.dropped(id,transfer);
            }
            let ready = self.opened.iter().flat_map(|(&object,open)|open.watch.ready().into_iter().map(move |key|(object,key))).collect::<Vec<_>>();
            for (object,key) in ready { self.relist(object,key); }
        }
        self.stream.step(now,out)?;
        #[cfg(feature = "local")]
        for (&object, open) in &mut self.opened {
            if out.timing.poll(&mut open.resend, now) { open.send(open.state.announce(object), now, out); }
        }
        Ok(())
    }

    fn close(&mut self,_reason:super::Close,now:u64,_out:&mut Out)->std::io::Result<bool> {
        self.closing=true;
        #[cfg(feature="local")]
        {self.opened.clear();self.asked.clear();self.operations.clear();if let Err(error)=self.observer.borrow_mut().close(){self.close_error.get_or_insert(error);}}
        let stream=match self.stream.close(now) {Ok(done)=>done,Err(error)=>{self.close_error.get_or_insert(error);true}};
        #[cfg(feature="local")]
        let native=match self.native.close() {Ok(done)=>done,Err(error)=>{self.close_error.get_or_insert(error);true}};
        #[cfg(not(feature="local"))]
        let native=true;
        if !stream || !native {return Ok(false)}
        #[cfg(feature="local")]
        if self.close_error.is_none() { self.packs.closed(); }
        self.closed=true;
        self.close_error.take().map_or(Ok(true),Err)
    }

    /// A host's listings and probes end with its route, and so does what its reads kept for it (`Stream`).
    fn route_ended(&mut self, route: u64) {
        self.hosts.retain(|(r, _), _| *r != route);
        self.probes.retain(|(r, _), _| *r != route);
        self.stream.route_ended(route);
    }

    /// The link ended: its opens close, its reads stop (a partial copy stays for the next read to go on with), its
    /// leases end.
    fn end(&mut self, _now: u64) {
        self.stream.end();
        #[cfg(feature = "local")]
        self.opened.clear();
        self.hosts.clear();
        self.probes.clear();
        #[cfg(feature = "local")]
        { self.asked.clear(); self.native.clear(); self.images.clear(); self.copies.clear(); }
        #[cfg(feature = "local")]
        self.operations.clear();
        #[cfg(feature = "local")]
        for lease in std::mem::take(&mut self.leases).into_values().flatten() { self.cache.release(APP, lease); }
        #[cfg(feature = "local")]
        let _ = self.cache.clean();
    }

    fn certify(&self) -> std::io::Result<()> { self.stream.io.finish() }
}

#[cfg(all(test, feature = "local"))]
#[path = "files.test.rs"]
mod tests;
