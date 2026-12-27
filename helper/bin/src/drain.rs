//! `dispatch-helper queue-drain`: sends the messages the host's queue store holds (parts/chat/queue/store.rs), whoever is
//! connected and whatever they show: a helper sends only for the chats its app has open, and ends with its connection.
//! Every helper that stores a message starts it (`launch`); one runs per account (a lock beside the store).
//!
//! It is a client, not another sender: it runs an ordinary helper (`local`), opens the tmux servers that already run,
//! never starting one, and keeps open the chats the stored messages name. That helper sends as for an app, by the
//! store's own claims, so two helpers never send one message. It takes no part in agent hooks (`draining`): approvals
//! stay with the user's connections and the terminal. It ends once nothing stored can be sent to an agent it can reach.
use crate::parts::chat::queue::store::{self, Record};
use crate::tape::Tape;
use messages::api::{self, Call, Envelope, EnvelopeCall, Notify, Outcome, commands, notify};
use std::{collections::{BTreeMap, BTreeSet}, fs::{self, File}, io::{self, Read, Write}, os::{fd::AsRawFd, unix::fs::{MetadataExt, OpenOptionsExt}},
    path::{Path, PathBuf}, process::{Child, ChildStdin, ChildStdout, Command, Stdio}, time::{Duration, Instant, SystemTime}};

/// How often the store is read again.
const SCAN: Duration = Duration::from_secs(5);
/// Scans in a row with nothing to send before it ends (an agent is found a moment after its tmux server is opened).
const QUIET: u32 = 4;
/// The longest it runs (awake time). A message still waiting goes with the next connection, which starts it again.
const LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);
const ANSWER: Duration = Duration::from_secs(30);
/// Set in the helper it runs.
const DRAINING: &str = "DISPATCH_QUEUE_DRAINING";
/// Starts it from a test's helper too (`launch`).
const ASKED: &str = "DISPATCH_QUEUE_DRAIN";

/// Whether this helper is the drainer's own.
pub(crate) fn draining() -> bool { std::env::var_os(DRAINING).is_some() }

/// The PATH this helper found its programs on (the login shell's: native/startup.rs `searched`), for the drainer's.
pub(crate) static SEARCHED: std::sync::OnceLock<std::ffi::OsString> = std::sync::OnceLock::new();

/// Starts the drainer, detached. Best effort: without it the message goes while its chat is open in an app, as noted.
/// Never from a replay or a capture (nothing of it is on the tape), nor a test's helper unless asked: nobody would end it.
pub(crate) fn launch(tape: &Tape) {
    if tape.replaying() || tape.recording() || draining() { return }
    let own = crate::process::test_root().is_none() && crate::process::home().ok().map(PathBuf::into_os_string) == crate::home_variable();
    if !own && std::env::var_os(ASKED).is_none() { return }
    let started = (|| {
        let mut command = Command::new(std::env::current_exe()?);
        command.arg("queue-drain").current_dir("/").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        // Not this connection's: its recording, its transport's marks and the terminal it was started from.
        for name in ["DISPATCH_CAPTURE", "DISPATCH_REPLAY", crate::surface::HEARTBEAT, "TMUX", "TMUX_PANE", crate::hooks::ENDPOINT, crate::hooks::CAPABILITY,
            "SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY", "SSH_AUTH_SOCK"] { command.env_remove(name); }
        if let Some(path) = SEARCHED.get() { command.env("PATH", path); }
        let mut child = interop::sys::detached(&mut command).spawn()?;
        std::thread::Builder::new().name("queue-drain".into()).spawn(move || child.wait().map(drop))
    })();
    if let Err(error) = started { note!("dispatch-helper: queued messages are sent only while their chat is open: {error}"); }
}

/// A stored conversation with something to send, and when its file last changed.
struct Waiting { record: Record, changed: SystemTime }

fn directory() -> io::Result<PathBuf> { Ok(crate::parts::helper::storage()?.join(store::DIRECTORY)) }

fn read(path: &Path) -> io::Result<Waiting> {
    let file = File::options().read(true).custom_flags(NOFOLLOW).open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.uid() != crate::process::uid() || metadata.mode() & 0o077 != 0 || metadata.nlink() != 1 || metadata.len() > store::LIMIT {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut bytes = Vec::new();
    (&file).take(store::LIMIT).read_to_end(&mut bytes)?;
    Ok(Waiting { record: Record::decode(&bytes).map_err(|_| io::ErrorKind::InvalidData)?, changed: metadata.modified()? })
}

/// What waits for an agent in tmux: one in a helper's own terminal ends with that helper, or is served by it.
fn waiting(directory: &Path) -> Vec<Waiting> {
    fs::read_dir(directory).into_iter().flatten().flatten().map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "q")).filter_map(|path| read(&path).ok())
        .filter(|waiting| waiting.record.mux == "tmux" && (waiting.record.sendable() || waiting.record.claimed())).collect()
}

#[cfg(target_os = "macos")]
const NOFOLLOW: i32 = 0x0100;
#[cfg(not(target_os = "macos"))]
const NOFOLLOW: i32 = 0o400000;

/// The helper it runs, as an app has one.
struct Helper {
    child: Child, input: Option<ChildStdin>, output: ChildStdout, bytes: Vec<u8>, serial: u64, ended: bool,
    /// The servers it opened, by the object each was opened as; and each one's panes with a chat.
    opened: BTreeMap<u16, u32>, chats: BTreeMap<u32, BTreeSet<u32>>,
    /// Each open chat's conversation, by its object.
    conversations: BTreeMap<u32, Option<String>>,
    /// The object each chat is open as; and the tmux servers its helper listed.
    open: BTreeMap<u32, u32>, servers: BTreeSet<u16>,
    results: BTreeMap<u64, Outcome>, objects: u32,
}

impl Helper {
    fn start() -> io::Result<Self> {
        let mut child = Command::new(std::env::current_exe()?).arg("local").env(DRAINING, "1").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        let (input, output) = (child.stdin.take(), child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?);
        crate::io::nonblocking(output.as_raw_fd())?;
        Ok(Self { child, input, output, bytes: Vec::new(), serial: 0, ended: false, opened: BTreeMap::new(), chats: BTreeMap::new(),
            conversations: BTreeMap::new(), open: BTreeMap::new(), servers: BTreeSet::new(), results: BTreeMap::new(), objects: 0 })
    }

    fn send<C: Call>(&mut self, params: Vec<u8>) -> io::Result<u64> {
        self.serial += 1;
        let mut frame = Vec::new();
        messages::wire::sized(&mut frame, |out| Envelope::Call(EnvelopeCall { route: 0, call: self.serial, part: C::PART, command: C::ID, params }).write(out));
        self.input.as_mut().ok_or(io::ErrorKind::BrokenPipe)?.write_all(&frame)?;
        Ok(self.serial)
    }

    /// Takes what the helper says until `until`, or until `call` is answered.
    fn listen(&mut self, call: Option<u64>, until: Instant) -> io::Result<()> {
        while !self.ended && call.is_none_or(|call| !self.results.contains_key(&call)) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() { break }
            if !crate::io::wait(&[(self.output.as_raw_fd(), false)], Some(left.as_millis() as u64 + 1))[0].0 { continue }
            let mut bytes = [0; 1 << 16];
            match self.output.read(&mut bytes) {
                Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => continue,
                Ok(0) | Err(_) => { self.ended = true; break }
                Ok(size) => self.bytes.extend_from_slice(&bytes[..size]),
            }
            for envelope in crate::surface::envelopes(&mut self.bytes)? { self.take(envelope); }
        }
        Ok(())
    }

    fn take(&mut self, envelope: Envelope) {
        match envelope {
            Envelope::Result(result) => { self.results.insert(result.call, result.outcome); }
            Envelope::Notify(told) => match Notify::read(told.part, told.notify, &told.data) {
                Some(Notify::Mux(notify::Mux::Tree(tree))) => {
                    let chats = tree.tree.sessions.iter().flat_map(|session| &session.windows).chain(&tree.tree.detached)
                        .flat_map(|window| &window.panes).filter_map(|pane| pane.chat).collect();
                    self.chats.insert(tree.object, chats);
                }
                Some(Notify::Mux(notify::Mux::Backends(listed))) => {
                    self.servers = listed.backends.backends.iter().filter(|backend| backend.kind == api::MuxKind::TMUX).map(|backend| backend.id).collect();
                }
                Some(Notify::Chat(notify::Chat::Listing(listing))) => {
                    let conversation = listing.listing.and_then(|listing| listing.value.conversation);
                    self.conversations.insert(listing.object, conversation);
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn call<C: Call>(&mut self, params: Vec<u8>) -> io::Result<Option<C::Result>> {
        let call = self.send::<C>(params)?;
        self.listen(Some(call), Instant::now() + ANSWER)?;
        Ok(match self.results.remove(&call) { Some(Outcome::Ok(bytes)) => C::read_result(&bytes), _ => None })
    }

    fn object(&mut self) -> u32 { self.objects += 1; self.objects }
}

/// The account's one drainer: held while it runs. Its file gone (`quit`) ends it.
struct Lock { file: File, path: PathBuf }

impl Lock {
    fn take(directory: &Path) -> io::Result<Option<Self>> {
        let path = directory.join("drain.lock");
        let file = File::options().read(true).write(true).create(true).truncate(false).mode(0o600).custom_flags(NOFOLLOW).open(&path)?;
        Ok(file.try_lock().is_ok().then_some(Self { file, path }))
    }
    fn held(&self) -> bool {
        match (self.file.metadata(), fs::symlink_metadata(&self.path)) { (Ok(mine), Ok(found)) => (mine.dev(), mine.ino()) == (found.dev(), found.ino()), _ => false }
    }
}

/// Ends the account's drainer, if one runs (uninstall), and waits for it: it looks at its lock with every scan.
pub(crate) fn quit() -> io::Result<()> {
    let path = directory()?.join("drain.lock");
    let file = match File::options().read(true).custom_flags(NOFOLLOW).open(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        file => file?,
    };
    if file.try_lock().is_ok() { return Ok(()) }
    fs::remove_file(&path)?;
    let until = Instant::now() + SCAN * 4;
    while file.try_lock().is_err() {
        if Instant::now() >= until { return Err(io::Error::new(io::ErrorKind::TimedOut, "still sending a message")) }
        crate::io::wait(&[], Some(100));
    }
    Ok(())
}

/// The drainer's own process.
pub fn run() -> io::Result<()> {
    let directory = directory()?;
    let started = Instant::now();
    let Some(mut lock) = Lock::take(&directory)? else { return Ok(()) };
    let mut helper = Helper::start()?;
    let object = helper.object();
    helper.call::<commands::MuxOpen>(api::MuxOpenParams { features: None, object, key: api::MuxKey::Backends }.encoded())?;
    let (mut quiet, mut since) = (0, SystemTime::now());
    loop {
        if helper.ended || !lock.held() { break }
        let stored = waiting(&directory);
        if stored.iter().any(|waiting| !helper.shows(&waiting.record)) { helper.find()?; }
        let reached = helper.follow(&stored)?;
        if reached { quiet = 0; } else {
            if quiet == 0 { since = SystemTime::now(); }
            quiet += 1;
        }
        if quiet >= QUIET || started.elapsed() >= LIFETIME {
            // It lets go of the lock, then looks once more: a message stored meanwhile found it held, and was left to it.
            drop(lock);
            let again = started.elapsed() < LIFETIME && waiting(&directory).iter().any(|waiting| waiting.changed >= since);
            match if again { Lock::take(&directory)? } else { None } { Some(taken) => { lock = taken; quiet = 0; } None => break }
        }
        helper.listen(None, Instant::now() + SCAN)?;
    }
    helper.end()
}

impl Helper {
    /// Whether a chat it has open is `record`'s conversation.
    fn shows(&self, record: &Record) -> bool { self.conversations.values().flatten().any(|conversation| *conversation == record.session) }

    /// Opens the tmux servers that run and are not open yet.
    fn find(&mut self) -> io::Result<()> {
        let mut ids: Vec<u16> = self.call::<commands::MuxFind>(api::MuxFindParams { kind: api::MuxKind::TMUX, key: String::new() }.encoded())?.map(|found| found.id).into_iter().collect();
        ids.extend(self.servers.iter().copied());
        for id in ids {
            if self.opened.contains_key(&id) { continue }
            let object = self.object();
            let key = api::MuxKey::Backend(api::MuxKeyBackend { id });
            if self.call::<commands::MuxOpen>(api::MuxOpenParams { features: None, object, key }.encoded())?.is_some() { self.opened.insert(id, object); }
        }
        Ok(())
    }

    /// Opens every chat its servers show whose conversation it does not know yet, and lets go of those nothing waits for.
    /// Whether one of `stored` can be sent, or is being sent.
    fn follow(&mut self, stored: &[Waiting]) -> io::Result<bool> {
        let chats: BTreeSet<u32> = if stored.is_empty() { BTreeSet::new() } else { self.chats.values().flatten().copied().collect() };
        for chat in &chats {
            if self.open.contains_key(chat) { continue }
            let object = self.object();
            if self.call::<commands::ChatOpen>(api::ChatOpenParams { object, key: api::ChatKey::Chat(api::ChatKeyChat { chat: *chat }) }.encoded())?.is_some() { self.open.insert(*chat, object); }
        }
        let gone: Vec<u32> = self.open.keys().filter(|chat| !chats.contains(chat)).copied().collect();
        for chat in gone {
            let Some(object) = self.open.remove(&chat) else { continue };
            self.conversations.remove(&object);
            self.call::<commands::ChatClose>(api::ChatCloseParams { object }.encoded())?;
        }
        Ok(stored.iter().any(|waiting| self.shows(&waiting.record)))
    }

    /// Lets its helper finish what it types, as an app that quits does.
    fn end(mut self) -> io::Result<()> {
        self.input = None;
        let until = Instant::now() + ANSWER;
        while self.child.try_wait()?.is_none() {
            if Instant::now() >= until { self.child.kill()?; self.child.wait()?; break }
            crate::io::wait(&[], Some(50));
            let mut rest = [0; 1 << 16];
            let _ = self.output.read(&mut rest);
        }
        Ok(())
    }
}
