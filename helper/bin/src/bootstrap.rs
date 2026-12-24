//! Starting the host over ssh, one way for `dispatch-helper ssh` and the app's
//! ssh.open, over any transport (ssh.rs): the helper the app ships for the host's platform placed in the host's
//! private cache unless an identical copy is there, then started there as `local` on ssh's channel. The shell side is the
//! app's (`Dispatch/SSH/SSHBootstrapScript.swift`), moved here; every command runs under /bin/sh, whatever the login
//! shell is. Blocking: run it where waiting is fine (the CLI, an opening's own thread), every wait ended by `stop`.
use crate::ssh::{Channel, Lease, State, Stop, Transport};
use messages::api::SshOpenParams;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// What the start command prints just before the server takes its standard output: what came before is the login's.
const START: &str = "DISPATCH_START";

/// Prints one `DISPATCH_PLATFORM=<uname -s>:<uname -m>` line.
const PROBE: &str = "printf 'DISPATCH_PLATFORM=%s:%s\\n' \"$(uname -s)\" \"$(uname -m)\"";

/// Starts the helper on the host `transport` reaches as `command` (its arguments), `env` in its environment, as `params`
/// say: the payload's helper for the host's platform (installed unless there), else the helper they name. Its channel,
/// once the helper has its standard streams, and how long that took after the start command was sent, ms; or, on a host
/// that runs commands, why no helper starts there (`Ok(Err)`: upstream's fallback to plain SSH, SSHHostSessionDriver
/// .fallback). The outer error is the SSH's own (a lost connection or a cancel). A helper that
/// records (DISPATCH_CAPTURE) has the host's record too, from the host helper's first instruction (`captured`). The setup's
/// steps share `by` (none: `SETUP` from now; a second start's: the first's), and its greeting what is left of it: the
/// channel comes with when that is.
pub fn start(transport: &dyn Transport, params: &SshOpenParams, command: &str, env: &[(&str, &str)], stop: &Stop, provider: &crate::ssh::Provider, by: Option<std::time::Instant>) -> io::Result<io::Result<(Channel, u64, std::time::Instant)>> {
    let started = start_channel(transport, params, command, env, stop, provider, by)?;
    if params.pipe == Some(true) { return Ok(started) }
    Ok(match started {
        Ok((channel, took, by)) => Ok((stop.run(transport.locate_helper(channel))?, took, by)),
        Err(error) => Err(error),
    })
}

fn start_channel(transport: &dyn Transport, params: &SshOpenParams, command: &str, env: &[(&str, &str)], stop: &Stop, provider: &crate::ssh::Provider, by: Option<std::time::Instant>) -> io::Result<io::Result<(Channel, u64, std::time::Instant)>> {
    let env = match env.iter().map(|(name, value)| exported(name, value)).collect::<io::Result<Vec<_>>>() { Ok(env) => env, Err(error) => return Ok(Err(error)) };
    let env: String = env.into_iter().chain(captured()).collect();
    let setup = by.map_or_else(|| Deadline::new(SETUP), |at| Deadline(std::cell::Cell::new(at)));
    let started = if params.payload.is_empty() {
        let server = params.server.as_deref().unwrap_or("dispatch-helper");
        launch(transport, &format!("{env}printf '{START}\\n'\nexec {server} {command}"), stop, &setup)?.map_err(|said| io::Error::other(said.text))
    } else {
        // The iPhone's (its in-process ssh) tries the cache first, as upstream's iPhone does; the Mac's setup is as before.
        if matches!(params.transport, messages::api::SshTransport::Swift(_)) {
            crate::parts::permission::ssh::recheck(params, stop, provider)?;
            if let Some(started) = cached(transport, params, command, &env, stop, &setup)? {
                return Ok(Ok((started.0, started.1, setup.0.get())));
            }
        }
        let (probe, state) = setup.run(transport, PROBE, stop)?;
        if let Some(error) = lost(&state, "platform probe") { return Err(error) }
        if state.exit != Some(crate::ssh::Exit::Status(0)) { return Ok(Err(failed("the host refused commands", &probe, &state))) }
        crate::parts::permission::ssh::recheck(params, stop, provider)?;
        install(transport, params, command, &env, &String::from_utf8_lossy(&probe), stop, &setup)
    };
    Ok(started.map(|(channel, took)| (channel, took, setup.0.get())))
}

/// How a setup step whose channel ended without a status or a signal ended (upstream 5c2a590
/// SSHHostSessionDriver.establish): its connection's end for good (a host key changed at a key re-exchange: helper/ssh
/// transport.rs `exec`) is a refusal, which ssh.open says as one and the app does not retry; a lost connection a loss
/// to reconnect from, nothing more run for it (each step has a connection of its own: its loss is that connection's);
/// a cancel the cancel. None: the command ended by itself (`step`: what it was, for the words).
pub(crate) fn lost(state: &State, step: &str) -> Option<io::Error> {
    match &state.exit {
        Some(crate::ssh::Exit::Status(_) | crate::ssh::Exit::Signal(_)) => None,
        Some(crate::ssh::Exit::Cancelled) => Some(io::ErrorKind::Interrupted.into()),
        Some(crate::ssh::Exit::Refused) => {
            let said = term::osc_text(String::from_utf8_lossy(&state.stderr).trim()).to_string();
            Some(io::Error::new(io::ErrorKind::PermissionDenied, if said.is_empty() { format!("the host key changed during the {step}") } else { said }))
        }
        Some(crate::ssh::Exit::Lost) | None => Some(io::Error::new(io::ErrorKind::ConnectionAborted, format!("the SSH connection ended during the {step}"))),
    }
}

/// How a wait on the host's helper that ran out of its time ends, in upstream's words (SSHTimeout.message, which the
/// app's automatic reconnect tells a slow link by: Dispatch/SSH/SSHReconnect.swift `transient`).
pub(crate) const TIMEOUT: &str = "The remote operation timed out. Its outcome may be uncertain; it was not retried.";

/// A step that would begin after the setup's deadline (upstream SSHSetupFailure.timedOut).
const EXPIRED: &str = "setup timed out";

/// How a greeting begun at `started` gives up at its setup's deadline `by` (same clock, ms), as upstream's greet: one
/// begun with no time left as the setup timing out (`EXPIRED`), one whose wait ran out in SSHTimeout's words (`TIMEOUT`).
pub(crate) fn late(started: u64, by: u64) -> &'static str { if started >= by { EXPIRED } else { TIMEOUT } }

/// How long the setup's steps take in all, its greeting included (upstream SSHBootstrap.startHelper's deadline), after
/// the login and consent.
const SETUP: std::time::Duration = std::time::Duration::from_secs(60);

/// The time a setup's steps share: a step that would start after it fails "setup timed out" (upstream
/// SSHSetupFailure.timedOut, which the app tells a slow link by), one still running then ends as a timed-out command. An
/// upload is paced by the link instead (`UPLOAD_STALL`, `tail`), and the time it took moves the deadline on, so a slow
/// link's upload leaves the other steps their time.
struct Deadline(std::cell::Cell<std::time::Instant>);
impl Deadline {
    fn new(within: std::time::Duration) -> Self { Self(std::cell::Cell::new(std::time::Instant::now() + within)) }
    /// When a step starting now has to end.
    fn left(&self) -> io::Result<std::time::Instant> {
        let at = self.0.get();
        if std::time::Instant::now() < at { Ok(at) } else { Err(io::Error::new(io::ErrorKind::TimedOut, EXPIRED)) }
    }
    /// `run` as a step of the setup.
    fn run(&self, transport: &dyn Transport, script: &str, stop: &Stop) -> io::Result<(Vec<u8>, State)> {
        let by = self.left()?;
        feed(transport, script, &mut &[][..], stop, crate::ssh::QUIET, Some(by.saturating_duration_since(std::time::Instant::now())))
    }
    /// `upload`, the deadline moved on by its time.
    fn paced<T>(&self, upload: impl FnOnce() -> T) -> T {
        let begun = std::time::Instant::now();
        let done = upload();
        self.0.set(self.0.get() + begun.elapsed());
        done
    }
}

/// The payload's helper for the platform `probe` names placed and started as `start` says, on a host that runs commands.
fn install(transport: &dyn Transport, params: &SshOpenParams, command: &str, env: &str, probe: &str, stop: &Stop, setup: &Deadline) -> io::Result<(Channel, u64)> {
    let name = platform(probe)?;
    let payload = params.payload.iter().find(|p| p.platform == name).ok_or_else(|| unsupported(format!("no helper for {name} in the payload")))?;
    let path = std::ffi::OsStr::from_bytes(&payload.path);
    let (size, digest) = identity(path.as_ref())?;
    let verify = verify(size, &digest);
    let hooks = hooks(params);
    for root in [Root::Home, Root::Runtime] {
        if root == Root::Runtime {
            if hooks { return Err(io::Error::other(format!("{}, and agent hooks need it: turn hooks off for this host to use the helper", Root::Home.blocked()))); }
            let (said, _) = setup.run(transport, &runtime_probe(), stop)?;
            if !String::from_utf8_lossy(&said).lines().any(|l| l == "DISPATCH_RUNTIME") {
                return Err(io::Error::other(format!("{}; no private runtime folder (XDG_RUNTIME_DIR) to use instead", Root::Home.blocked())));
            }
        }
        let begin = format!(
            "{}\n{verify} || fail missing\ncd -P \"$HOME\" || fail \"no home folder\"\n{env}printf '{START}\\n'\nexec \"{}\" {command}",
            preamble(&digest, root), root.helper(&digest)
        );
        let check = format!("{}\n{}", preamble(&digest, root), blocked(size, &digest));
        let gzipped = compressed(path.as_ref()) && matches!(params.transport, messages::api::SshTransport::Openssh(_));
        let send = |gzip: bool| {
            let mut input: Box<dyn Read> = if gzip { Box::new(File::open(path)?) } else { helper(path.as_ref())? };
            feed(transport, &upload(&digest, size, &staging()?, root, gzip), &mut *input, stop, UPLOAD_STALL, Some(tail(size)))
        };
        let upload = || {
            let (out, state) = send(gzipped)?;
            if gzipped && state.exit != Some(crate::ssh::Exit::Status(0))
                && matches!(reason(&out).as_deref(), Some(NO_GZIP | GZIP_FAILED))
            {
                return send(false);
            }
            Ok((out, state))
        };
        if let Some(started) = place(transport, &begin, &check, &upload, stop, setup)? { return Ok(started); }
    }
    Err(io::Error::other(Root::Runtime.blocked()))
}

/// Agent hooks run the home folder's copy (`~/.dispatch/bin/dispatch-helper`): a grant with them never moves it.
fn hooks(params: &SshOpenParams) -> bool {
    params.permission.as_ref().and_then(|p| p.capabilities.as_ref()).is_some_and(|c| c.iter().any(|c| c == "hooks.configure"))
}

/// The helper started from the cache in one command when it is there (upstream 00bcfa5 SSHBootstrapScript.cachedLaunch,
/// which cut the iPhone's reconnects by two round trips): the host's platform picked among the payload's helpers, the
/// cached file checked as `install`'s start checks it and started, from the home folder, or, when only `test -x`
/// refuses it there (`blocked`) and the grant installs no agent hooks, from the runtime folder. None when it started
/// nothing (no helper of the host's platform, a cache that lacks it or fails its checks, a folder that is not safe): the
/// probe and `install` then decide and say why, as without a cache. A payload file that cannot be read is left out here
/// (`install` says what is wrong with it).
fn cached(transport: &dyn Transport, params: &SshOpenParams, command: &str, env: &str, stop: &Stop, setup: &Deadline) -> io::Result<Option<(Channel, u64)>> {
    let start = |root: Root, size: usize, digest: &str| format!(
        "{}\nif {}; then\ncd -P \"$HOME\" || exit 3\n{env}printf '{START}\\n'\nexec \"{}\" {command}\nfi",
        preamble(digest, root), verify(size, digest), root.helper(digest));
    let mut cases = String::new();
    for payload in &params.payload {
        let names: Vec<&str> = PLATFORMS.iter().filter(|(_, name)| *name == payload.platform).map(|(uname, _)| *uname).collect();
        if names.is_empty() { continue }
        let Ok((size, digest)) = identity(std::ffi::OsStr::from_bytes(&payload.path).as_ref()) else { continue };
        let runtime = if hooks(params) { String::new() } else { format!("\n{} || exit 3\n{}", blocked(size, &digest), start(Root::Runtime, size, &digest)) };
        cases += &format!("{})\n{}{runtime}\nexit 3;;\n", names.join("|"), start(Root::Home, size, &digest));
    }
    if cases.is_empty() { return Ok(None) }
    Ok(launch(transport, &format!("case \"$(uname -s):$(uname -m)\" in\n{cases}*) exit 3;;\nesac"), stop, setup)?.ok())
}

/// The expanded size and SHA-256 of a payload. Aliases of the same file share the
/// result only when they use the same decoder and the opened file has not changed.
fn identity(path: &Path) -> io::Result<(usize, String)> {
    use std::os::unix::fs::MetadataExt;
    type FileKey = (u64, u64, bool);
    type Version = (u64, i64, i64, i64, i64);
    type Known = std::collections::BTreeMap<FileKey, (Version, (usize, String))>;
    static KNOWN: std::sync::Mutex<Known> = std::sync::Mutex::new(std::collections::BTreeMap::new());
    let mut file = File::open(path)?;
    let gzip = compressed(path);
    let before = file.metadata()?;
    let key = (before.dev(), before.ino(), gzip);
    let version = |m: &std::fs::Metadata| (m.size(), m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec());
    let before = version(&before);
    if let Some((known, identity)) = KNOWN.lock().unwrap().get(&key) && *known == before { return Ok(identity.clone()) }
    #[cfg(all(test, feature = "local"))]
    tests::IDENTITY_WORK.with(|work| work.set(work.get() + 1));
    let (mut size, mut hash) = (0, messages::sha256::State::new());
    if gzip {
        let bytes = expand(&mut file, path)?;
        size = bytes.len();
        hash.update(&bytes);
    } else {
        chunks(&mut file, |chunk| { size += chunk.len(); hash.update(chunk); Ok(true) })?;
    }
    let identity = (size, hash.finish().iter().map(|b| format!("{b:02x}")).collect::<String>());
    if file.metadata().is_ok_and(|after| version(&after) == before) {
        KNOWN.lock().unwrap().insert(key, (before, identity.clone()));
    }
    Ok(identity)
}

fn compressed(path: &Path) -> bool { path.extension().is_some_and(|ext| ext == "gz") }

/// The helper a payload file holds: `<platform>.gz` expanded (the iPhone ships its helpers gzipped, startup::payloads),
/// read whole since its declared length bounds it; any other file as it is, a chunk at a time. The upload, its size and
/// its SHA-256 are always the expanded helper's (upstream HelperBootstrap.helper).
fn helper(path: &Path) -> io::Result<Box<dyn Read>> {
    let mut file = File::open(path)?;
    if !compressed(path) { return Ok(Box::new(file)); }
    Ok(Box::new(io::Cursor::new(expand(&mut file, path)?)))
}

fn expand(file: &mut File, path: &Path) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;
    let size = data.len().checked_sub(4).map_or(0, |at| u32::from_le_bytes(data[at..].try_into().unwrap()) as usize);
    let mut out = Vec::with_capacity(size);
    ssp::zlib::gunzip(&data, size, &mut out)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("SSH helper is missing or invalid ({}: {e:?})", path.display())))?;
    Ok(out)
}

/// The helper started from its cache (`begin`), uploaded there first unless an identical copy is there; None: that folder
/// cannot run programs (`check` printed DISPATCH_NOEXEC: the copy verifies, but `test -x` refuses it), nothing uploaded
/// once that is known. A start failing with no reason of its own is a helper not there either (as the app's install:
/// only an unsafe or unmakeable cache says why); an upload failing for a reason another attempt can fix (`transient`)
/// is tried once more.
fn place(transport: &dyn Transport, begin: &str, check: &str, upload: &dyn Fn() -> io::Result<(Vec<u8>, State)>, stop: &Stop, setup: &Deadline) -> io::Result<Option<(Channel, u64)>> {
    let blocked = || setup.run(transport, check, stop).map(|(said, _)| String::from_utf8_lossy(&said).lines().any(|l| l == "DISPATCH_NOEXEC"));
    let said = match launch(transport, begin, stop, setup)? { Ok(started) => return Ok(Some(started)), Err(said) => said };
    if said.reason.as_deref().is_some_and(|r| r != "missing") { return Err(io::Error::other(said.text)); }
    if blocked()? { return Ok(None); }
    let mut failure = None;
    for attempt in 0..2 {
        setup.left()?;
        let (given, error) = match setup.paced(upload) {
            Ok((_, state)) if state.exit == Some(crate::ssh::Exit::Status(0)) => { failure = None; break; }
            Ok((out, state)) => (reason(&out), failed("could not install the helper", &out, &state)),
            // Stalled (`UPLOAD_STALL`), or past its `tail`: no reason of its own, so tried once more (upstream's setup
            // attempt), and said in upstream's words, which the app tells a slow link by (SSHAutomaticFailure.transient).
            Err(e) if e.kind() == io::ErrorKind::TimedOut => (None, e),
            Err(e) => return Err(e),
        };
        failure = Some(error);
        // How a folder that cannot run programs answers once the file is in place (`test -x` asks the kernel).
        if given.as_deref() == Some("installed helper does not verify") && blocked()? { return Ok(None); }
        if attempt == 1 || !transient(given.as_deref()) { break; }
    }
    if let Some(failure) = failure { return Err(failure); }
    match launch(transport, begin, stop, setup)? {
        Ok(started) => Ok(Some(started)),
        Err(said) => Err(io::Error::other(said.text)),
    }
}

/// How long an upload goes with ssh taking none of it before it fails, however long the whole upload takes: ssh takes
/// what it can buffer at once, then at the link's pace (upstream d48a6815 SSHBootstrap.uploadStall).
const UPLOAD_STALL: std::time::Duration = std::time::Duration::from_secs(25);

/// Once ssh took the whole upload: what it still buffers (up to its channel window, about 2 MiB) reaching the host at
/// 4 KiB/s or better, and the host's checks (upstream d48a6815 SSHBootstrap.uploadTail).
fn tail(bytes: usize) -> std::time::Duration { std::time::Duration::from_millis(30_000 + bytes as u64 * 1000 / 4096) }

/// Reasons another attempt can fix (upstream SSHBootstrapScript.transient): the upload broke off or the file changed
/// under it; one that gave none (the channel dropped, a signal) too. Everything else fails the same way again.
fn transient(reason: Option<&str>) -> bool {
    reason.is_none_or(|r| ["upload interrupted", "upload incomplete", "upload checksum mismatch", "cannot install the helper",
        "installed helper does not verify", "cannot create the upload folder"].contains(&r))
}

/// Where the helper's cache is (upstream SSHBootstrapScript.Root): the home folder's `.dispatch`, or the runtime folder's
/// `dispatch` ($XDG_RUNTIME_DIR, the account's own) when the home folder cannot run programs (a noexec mount or a policy)
/// and the grant installs no agent hooks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Root { Home, Runtime }

impl Root {
    /// The commands that enter its private folder, PRIVATE's functions defined.
    fn entry(self) -> &'static str { match self { Root::Home => HOME, Root::Runtime => RUNTIME } }
    /// The helper the start command runs from it.
    fn helper(self, digest: &str) -> String {
        match self {
            Root::Home => format!("$HOME/.dispatch/bin/versions/{digest}/dispatch-helper"),
            Root::Runtime => format!("$XDG_RUNTIME_DIR/dispatch/bin/versions/{digest}/dispatch-helper"),
        }
    }
    /// Why it cannot (upstream folderCannotRunPrograms).
    fn blocked(self) -> String {
        let folder = match self { Root::Home => "the home folder", Root::Runtime => "the runtime folder (XDG_RUNTIME_DIR)" };
        format!("{folder} cannot run programs (noexec mount or policy), so the helper cannot start there")
    }
}

/// Ends input and waits for the helper before releasing SSH. Its caller owns the physical worker doing this wait.
pub(crate) fn release(channel:crate::ssh::Stream)->io::Result<()>{
    let(mut input,mut lease)=channel.finish()?;
    let result=input.close(||{}).and_then(|()|lease.as_mut().map_or(Ok(()),|lease|ended(lease,&Stop::default()).map(drop)));
    let close=lease.as_mut().map_or(Ok(()),|lease|lease.close(||{}));
    result.and(close)
}

/// Why a start command did not start the helper: its last `dispatch-setup:` reason if it gave one, and what to say (that
/// reason, else what ssh said).
struct Said { reason: Option<String>, text: String }

/// Runs `script` under /bin/sh, a step of `setup`, and reads its output to the start line: the server then, or why it did
/// not start.
fn launch(transport: &dyn Transport, script: &str, stop: &Stop, setup: &Deadline) -> io::Result<Result<(Channel, u64), Said>> {
    let by = setup.left()?;
    let begun = std::time::Instant::now();
    let mut channel = stop.run(transport.exec_setup(sh(script)))?;
    let mut said = Vec::new();
    for _ in 0.. {
        let Some(text) = until(&mut channel.input, stop, Some(by))? else { break };
        if text == START {
            return Ok(Ok((channel, begun.elapsed().as_millis() as u64)));
        }
        capture_line(&mut said, &text)?;
    }
    let (_, mut lease) = channel.finish()?;
    let state = ended(&mut lease, stop)?;
    // Its connection ended (upstream 5c2a590): not a cache miss nor the helper's failure, so no further step.
    if let Some(error) = lost(&state, "helper's start") { return Err(error) }
    let reason = reason(&said);
    let text = reason.clone().unwrap_or_else(|| failed("the server did not start", &said, &state).to_string());
    Ok(Err(Said { reason, text }))
}

/// Runs `script` under /bin/sh with `input` as its standard input: its standard output and how it ended.
pub(crate) fn run(transport: &dyn Transport, script: &str, input: &[u8], stop: &Stop) -> io::Result<(Vec<u8>, State)> {
    feed(transport, script, &mut &input[..], stop, crate::ssh::QUIET, None)
}

/// `run` with what `input` reads as the standard input, a chunk at a time (upstream SSHCommand.run with `stall`): it fails
/// once the command takes none of it for `stall`, and, with a `tail`, when it has not answered that long after it took
/// the last byte (else within `QUIET` of each byte it answers), in upstream's words (SSHCommand.stalled, .timedOut).
fn feed(transport: &dyn Transport, script: &str, input: &mut dyn Read, stop: &Stop, stall: std::time::Duration, tail: Option<std::time::Duration>) -> io::Result<(Vec<u8>, State)> {
    let mut channel = stop.run(transport.exec_setup(sh(script)))?;
    chunks(input, |chunk| send(&mut channel.output, chunk, stop, stall)).map_err(|e| match e.kind() {
        io::ErrorKind::TimedOut => io::Error::new(e.kind(), format!("The helper upload stalled: ssh took none of it for {} s.", stall.as_secs())),
        _ => e,
    })?;
    let deadline = tail.map(|tail| std::time::Instant::now() + tail);
    let (mut output, mut lease) = channel.finish()?;
    let mut said = Vec::new();
    for _ in 0.. {
        let Some(text) = until(&mut output, stop, deadline)? else { break };
        capture_line(&mut said, &text)?;
    }
    Ok((said, ended(&mut lease, stop)?))
}

/// Writes `bytes` to a command's standard input, or what of them it read before it ended (what it said and how it
/// ended say why); whether it took them all. Paced by what it takes, not by the clock (upstream d48a6815 SSHCommand.run's
/// `stall`): a `TimedOut` error once it took none for `stall`, however long taking them all lasts.
fn send(output: &mut File, mut bytes: &[u8], stop: &Stop, stall: std::time::Duration) -> io::Result<bool> {
    let mut pace = Pace { last: std::time::Instant::now(), stall };
    for _ in 0.. {
        if bytes.is_empty() {
            break;
        }
        match output.write(bytes) {
            Ok(n) => { bytes = &bytes[n..]; pace.took(std::time::Instant::now()) }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let left = pace.left(std::time::Instant::now());
                if left.is_zero() { return Err(io::Error::new(io::ErrorKind::TimedOut, format!("no input taken for {} s", stall.as_secs()))); }
                drop(stop.wait(&[(output.as_raw_fd(), true)], Some(left.as_millis().max(1) as u64))?)
            }
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => return Ok(false),
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

/// What `input` reads, a chunk at a time until it ends or `each` says stop: an install payload is a whole helper (a debug
/// one is hundreds of MB), never all of it in memory.
fn chunks(input: &mut dyn Read, mut each: impl FnMut(&[u8]) -> io::Result<bool>) -> io::Result<()> {
    let mut chunk = vec![0; 1 << 16];
    for _ in 0.. {
        let n = match input.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if !each(&chunk[..n])? {
            break;
        }
    }
    Ok(())
}

/// Why a helper that ended before it greeted ended, from how its ssh ended (upstream SSHBootstrapScript.launchFailure),
/// and whether another start may pass: never for 126 (its folder cannot run programs), 127 (it could not be started) or
/// a setup step's own reason; any other end may (upstream df50934: "other exits are retried once as before").
pub(crate) fn stopped(state: &State) -> (String, bool) {
    let said = String::from_utf8_lossy(&state.stderr).lines().map(str::trim).filter(|l| !l.is_empty()).take(3).collect::<Vec<_>>().join(" / ");
    let said = if said.is_empty() { String::new() } else { format!(": {}", term::osc_text(&said)) };
    match (&state.exit, reason(&state.stderr)) {
        (Some(crate::ssh::Exit::Status(126)), _) => ("the helper's folder cannot run programs (noexec mount or policy), so the helper cannot start there".into(), false),
        (Some(crate::ssh::Exit::Status(127)), _) => (format!("the helper could not be started{said}"), false),
        (_, Some(reason)) => (format!("could not start the helper: {reason}"), false),
        (Some(crate::ssh::Exit::Status(status)), _) => (format!("the helper stopped before it answered (exit status {status}){said}"), true),
        _ => (format!("the helper stopped before it answered{said}"), true),
    }
}

/// How far a command took its input (upstream SSHInputPace): stalled once it took nothing for `stall`; progress never
/// moves back.
struct Pace { last: std::time::Instant, stall: std::time::Duration }
impl Pace {
    fn took(&mut self, at: std::time::Instant) { self.last = self.last.max(at) }
    /// What is left of `stall` at `at`: none once stalled.
    fn left(&self, at: std::time::Instant) -> std::time::Duration { self.stall.saturating_sub(at.saturating_duration_since(self.last)) }
}

/// How the command ended, once it did.
pub(crate) fn ended(lease: &mut impl crate::ssh::Completion, stop: &Stop) -> io::Result<State> {
    for _ in 0.. {
        let state = lease.state()?;
        if state.exit.is_some() {
            return Ok(state);
        }
        lease.wait(stop)?;
    }
    unreachable!("SSH completion wait ended")
}

const STDOUT_LIMIT: usize = 64 << 10;

fn too_much_output() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "SSH setup output exceeds 64 KiB")
}

fn capture_line(said: &mut Vec<u8>, text: &str) -> io::Result<()> {
    if text.len() >= STDOUT_LIMIT - said.len() { return Err(too_much_output()) }
    said.extend_from_slice(text.as_bytes());
    said.push(b'\n');
    Ok(())
}

/// The next line of `input` without its newline, read a byte at a time so nothing after it is taken (the protocol's
/// bytes follow the start line); None at its end. By `deadline` (upstream SSHCommand.timedOut's words past it), or
/// without one within `QUIET` of each byte.
fn until(input: &mut File, stop: &Stop, deadline: Option<std::time::Instant>) -> io::Result<Option<String>> {
    let (mut text, mut byte) = (Vec::new(), [0]);
    for turn in 0.. {
        if turn % 1024 == 0 {
            if !stop.0.is_empty() { stop.wait(&[], Some(0))?; }
            if deadline.is_some_and(|by| std::time::Instant::now() >= by) {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "SSH command cancelled or timed out."));
            }
        }
        match input.read(&mut byte) {
            Ok(0) if text.is_empty() => return Ok(None),
            Ok(0) => break,
            Ok(_) if byte[0] == b'\n' => break,
            Ok(_) if text.len() == STDOUT_LIMIT => return Err(too_much_output()),
            Ok(_) => text.push(byte[0]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let left = deadline.map(|d| d.saturating_duration_since(std::time::Instant::now()));
                if left.is_some_and(|l| l.is_zero()) { return Err(io::Error::new(io::ErrorKind::TimedOut, "SSH command cancelled or timed out.")); }
                drop(stop.wait(&[(input.as_raw_fd(), false)], left.map(|l| l.as_millis().max(1) as u64))?)
            }
            Err(e) => return Err(e),
        }
    }
    Ok(Some(String::from_utf8_lossy(&text).into_owned()))
}

/// `script` as one command line for any login shell.
fn sh(script: &str) -> String {
    format!("exec /bin/sh -c {}", quote(script))
}

fn unsupported(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message)
}

/// A step that failed: its reason, else ssh's diagnostics and how it ended.
fn failed(what: &str, said: &[u8], state: &State) -> io::Error {
    let reason = reason(said).unwrap_or_else(|| format!("{:?}: {}", state.exit, term::osc_text(String::from_utf8_lossy(&state.stderr).trim())));
    io::Error::other(format!("{what}: {reason}"))
}

/// The reason a setup command gave (`dispatch-setup: <reason>`, its last such line), if it gave one.
fn reason(said: &[u8]) -> Option<String> {
    String::from_utf8_lossy(said).lines().rev().find_map(|l| l.strip_prefix("dispatch-setup: ")).map(|s| term::osc_text(s).into_owned())
}

/// The shipped helper's name for a probe's output.
fn platform(output: &str) -> io::Result<&'static str> {
    let lines: Vec<&str> = output.lines().filter(|l| l.starts_with("DISPATCH_PLATFORM=")).collect();
    let [line] = lines[..] else { return Err(io::Error::other("could not identify the host's platform")) };
    let uname = line.strip_prefix("DISPATCH_PLATFORM=").unwrap_or_default();
    // The app's SSHSetupFailure.unsupportedPlatform (the Mac then offers no integration for this host again), and the
    // reason the iPhone shows ("The helper could not start on <host>: …").
    PLATFORMS.iter().find(|(name, _)| *name == uname).map(|(_, helper)| *helper)
        .ok_or_else(|| unsupported("the helper runs on Linux or macOS on ARM64 or x86-64".into()))
}

/// `uname -s`:`uname -m` of each platform the helper runs on, and the shipped helper's name for it.
const PLATFORMS: [(&str, &str); 5] = [("Darwin:arm64", "darwin-universal"), ("Darwin:x86_64", "darwin-universal"),
    ("Linux:aarch64", "linux-aarch64"), ("Linux:arm64", "linux-aarch64"), ("Linux:x86_64", "linux-x86_64")];

/// A fresh name for an upload's private staging folder (lowercase letters, digits, dashes).
fn staging() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(format!("upload-{}", bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()))
}

/// Run after `preamble` when `verify` failed: prints DISPATCH_NOEXEC when the cached helper is the expected file, owned
/// by the account with mode 0700, and only `test -x` refuses it: a folder that cannot run programs (upstream
/// SSHBootstrapScript.blocked). It dates the file (`touch -c`) too: no helper runs from there to mark the version used,
/// and the helpers' cleanup removes a version nothing changed for a day.
fn blocked(size: usize, digest: &str) -> String {
    format!("safe_file dispatch-helper && set -- $(metadata dispatch-helper) && test \"$2\" = 700 && test \"$(wc -c < dispatch-helper | tr -d ' ')\" = '{size}' && test \"$(checksum dispatch-helper)\" = '{digest}' && ! test -x dispatch-helper && touch -c dispatch-helper && printf 'DISPATCH_NOEXEC\\n'")
}

/// Run after `preamble`: succeeds when the cached helper is the expected file.
fn verify(size: usize, digest: &str) -> String {
    format!("safe_file dispatch-helper && test -x dispatch-helper && test \"$(wc -c < dispatch-helper | tr -d ' ')\" = '{size}' && test \"$(checksum dispatch-helper)\" = '{digest}'")
}

const NO_GZIP: &str = "no gzip";
const GZIP_FAILED: &str = "compressed upload did not expand";

/// Reads the helper from stdin into an exclusive private staging directory, checks its size and SHA-256 on the host,
/// then renames it into place. The exclusive private staging directory prevents following a planted temporary link.
/// Concurrent uploads publish whole files. Existing cache permissions are verified, never repaired by chmod.
/// In the runtime folder (which no helper's cleanup visits) it then removes the other versions nothing changed for a day
/// (upstream pruneRuntimeVersions): a helper still running from one keeps running.
fn upload(digest: &str, size: usize, staging: &str, root: Root, gzip: bool) -> String {
    let verify = verify(size, digest);
    let (check, receive) = if gzip {
        (format!("\ncommand -v gzip >/dev/null 2>&1 || fail \"{NO_GZIP}\""),
         format!("(set -C; gzip -dc > '{staging}/dispatch-helper') || fail \"{GZIP_FAILED}\""))
    } else {
        (String::new(), format!("(set -C; cat > '{staging}/dispatch-helper') || fail \"upload interrupted\""))
    };
    let prune = match root {
        Root::Home => String::new(),
        Root::Runtime => format!("\nfind .. -mindepth 1 -maxdepth 1 -type d -name '{}' ! -name '{digest}' -mtime +0 -exec rm -rf {{}} + 2>/dev/null || :", "?".repeat(64)),
    };
    format!(
        "{}{check}
mkdir '{staging}' || fail \"cannot create the upload folder\"
trap 'rm -f {staging}/dispatch-helper {staging}/size; rmdir {staging} 2>/dev/null' EXIT HUP INT TERM
printf '%s\\n' '{size}' > '{staging}/size' 2>/dev/null || :
{receive}
test \"$(wc -c < '{staging}/dispatch-helper' | tr -d ' ')\" = '{size}' || fail \"upload incomplete\"
test \"$(checksum '{staging}/dispatch-helper')\" = '{digest}' || fail \"upload checksum mismatch\"
chmod 700 '{staging}/dispatch-helper' || fail \"cannot make the helper executable\"
test ! -e dispatch-helper && test ! -L dispatch-helper || safe_file dispatch-helper || fail \"unsafe cached helper\"
mv -f '{staging}/dispatch-helper' dispatch-helper || fail \"cannot install the helper\"
{verify} || fail \"installed helper does not verify\"{prune}",
        preamble(digest, root)
    )
}

/// Every child is reached from an already checked working directory. Keeping cwd inside it prevents replacement of an
/// ancestor redirecting an upload. Same-account processes are outside the helper's security boundary.
///
/// Existing directories are checked without spawning mkdir. If a folder is missing, concurrent creators are fine:
/// the result of mkdir is never trusted in place of checking the directory's owner and mode.
///
/// Every failure says why with `fail`: one `dispatch-setup: <reason>` line on stdout and on stderr.
const PRIVATE: &str = r#"umask 077
fail() {
  printf 'dispatch-setup: %s\n' "$*"
  printf 'dispatch-setup: %s\n' "$*" >&2
  exit 1
}
owner=$(id -u) || fail "cannot read the account id"
if test "$(uname -s)" = Darwin; then
  metadata() { stat -f '%u %Lp %l' "$1"; }
else
  metadata() { stat -c '%u %a %h' "$1"; }
fi
private_directory() {
  test ! -L "$1" && test -d "$1" || return 1
  set -- $(metadata "$1")
  test "$#" = 3 && test "$1" = "$owner" && test "$2" = 700
}
safe_file() {
  test ! -L "$1" && test -f "$1" || return 1
  set -- $(metadata "$1")
  test "$#" = 3 && test "$1" = "$owner" && test "$3" = 1 || return 1
  case "$2" in 600|700) return 0;; *) return 1;; esac
}
enter_private() {
  if ! private_directory "$1"; then
    mkdir "$1" 2>/dev/null
    if ! private_directory "$1"; then
      if test -e "$1" || test -L "$1"; then fail "unsafe folder $1"; else fail "cannot create folder $1"; fi
    fi
  fi
  cd -P "$1" || fail "cannot enter folder $1"
}"#;

/// The home folder's cache entered: `~/.dispatch`, the home folder writable by no one else.
const HOME: &str = r#"cd -P "$HOME" || fail "no home folder"
set -- $(metadata .)
test "$#" = 3 && test "$1" = "$owner" && test "$((0$2 & 022))" = 0 || fail "home folder writable by others"
enter_private .dispatch"#;

/// The runtime folder's cache entered: `$XDG_RUNTIME_DIR/dispatch`, the runtime folder absolute, the account's and 0700
/// (as the XDG base directory specification and systemd make it; upstream runtimeEntry).
const RUNTIME: &str = r#"case "$XDG_RUNTIME_DIR" in /*) ;; *) fail "no runtime folder (XDG_RUNTIME_DIR)";; esac
cd -P "$XDG_RUNTIME_DIR" || fail "cannot enter the runtime folder"
private_directory . || fail "runtime folder not private"
enter_private dispatch"#;

/// Prints DISPATCH_RUNTIME when the runtime folder could take the cache (RUNTIME's checks, `dispatch` in it private if
/// there), writing nothing (upstream runtimeProbe).
fn runtime_probe() -> String {
    format!(r#"if (
{PRIVATE}
case "$XDG_RUNTIME_DIR" in /*) ;; *) exit 1;; esac
cd -P "$XDG_RUNTIME_DIR" && private_directory . || exit 1
if test -e dispatch || test -L dispatch; then private_directory dispatch || exit 1; fi
) >/dev/null 2>&1; then printf 'DISPATCH_RUNTIME\n'; fi"#)
}

/// The private folders made and entered down to the digest's (`<root's cache>/bin/versions/<digest>`), and `checksum`.
fn preamble(digest: &str, root: Root) -> String {
    assert!(digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)), "a SHA-256 digest in hex");
    format!(
        r#"{PRIVATE}
{}
enter_private bin && enter_private versions && enter_private '{digest}'
command -v sha256sum >/dev/null 2>&1 || command -v shasum >/dev/null 2>&1 || fail "no sha256sum or shasum"
checksum() {{
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d ' ' -f 1
  elif command -v shasum >/dev/null 2>&1; then shasum -a 256 "$1" | cut -d ' ' -f 1
  else return 1; fi
}}
test ! -e dispatch-helper && test ! -L dispatch-helper || safe_file dispatch-helper || fail "unsafe cached helper"
"#,
        root.entry()
    )
}

/// Test runs (DISPATCH_CAPTURE set for this helper) trace the host's helpers too, as the app's bootstrap did
/// (`Dispatch/SSH/SSHBootstrap.swift` `captureExport`, moved as is): DISPATCH_CAPTURE=$HOME/<directory>/<its file name>
/// (helper-%p.rpl.zst: every helper there, nested ones included, writes its own file), where <directory> is
/// `.cache/dispatch-capture/` and the first 6 bytes, in hex, of the SHA-256 of the capture path's folder (a test case's
/// staging folder, so shared hosts keep cases apart); the tests collect that directory after each case. Exported before
/// the helper starts, so it records from its first instruction.
fn captured() -> Option<String> {
    let path = std::path::absolute(crate::surface::pattern()?).ok()?;
    let folder = path.parent()?.to_string_lossy().into_owned();
    let digest: String = messages::sha256::hash(folder.as_bytes())[..6].iter().map(|b| format!("{b:02x}")).collect();
    let (directory, name) = (format!(".cache/dispatch-capture/{digest}"), path.file_name()?.to_string_lossy().into_owned());
    Some(format!("mkdir -p \"$HOME/{directory}\" && export DISPATCH_CAPTURE=\"$HOME/{directory}/{name}\"\n"))
}

/// `export NAME='VALUE'` for the start script, which /bin/sh runs (`sh`) from a line the host's login shell reads first:
/// a value is never shell text in either. A name is a shell name; a value holds no quote, backslash or control
/// character, so it is literal inside single quotes for /bin/sh and for any login shell (fish reads `\\` and `\\'` there).
/// Anything else is refused (callers pass fixed values).
fn exported(name: &str, value: &str) -> io::Result<String> {
    let named = name.bytes().next().is_some_and(|b| b == b'_' || b.is_ascii_alphabetic()) && name.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric());
    if !named || value.chars().any(|c| c == '\'' || c == '\\' || c.is_control()) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "a start variable that is not plain text"));
    }
    Ok(format!("export {name}='{value}'\n"))
}

/// One shell word, for command text whose arguments remain separate from their enclosing shell.
pub(crate) fn quote(text: &str) -> String { format!("'{}'", text.replace('\'', "'\\''")) }

#[cfg(all(test, feature = "local"))]
#[path = "bootstrap.test.rs"]
mod tests;
#[cfg(all(test, feature = "local", target_os = "linux"))]
#[path = "bootstrap.peer.test.rs"]
mod peer_tests;
