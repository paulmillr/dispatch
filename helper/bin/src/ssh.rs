//! SSH exec channels: process and in-process transports share streams, diagnostics and owned cancellation.
use std::{future::Future as StdFuture, fs::File, io::{self, Read, Write}, os::{fd::{AsRawFd, OwnedFd, RawFd}, unix::net::UnixStream}, pin::Pin, sync::{Arc, Mutex}, task::{Context, Poll, Wake, Waker}, time::{Duration, Instant}};

#[cfg(feature = "local")]
mod openssh;
#[cfg(feature = "local")]
mod login;
#[cfg(feature = "local")]
pub(crate) use login::{Configuration, LoginKind, invocation, configuration, keepalive, closed_notice, exited, failure, session_environment, session_environment_of, send_environment, forwards_agent};

/// A pane's `dispatch-helper ssh` as its route shows: the tty it was found in (every pane showing that tty: a linked
/// window shows one in several), its login scope, and whether it handed its login to a client (ssh_opened.hidden).
#[derive(Clone, Debug, PartialEq)]
pub struct Origin {
    pub route: Option<u64>,
    pub destination: messages::api::SshDestination,
    pub hidden: bool,
    pub owner: Option<messages::api::SshProcess>,
}
/// What the ssh and mux parts share: current launchers keyed by tty, with an optional connected route, and the
/// foreground process identities of each pane's tty (the mux part's recorded samples: where SSH finds its launcher).
#[derive(Default)]
pub struct Shared {
    pub origins: std::collections::BTreeMap<u64, Origin>,
    #[cfg(feature = "local")]
    pub foreground: std::collections::BTreeMap<u64, Vec<crate::process::Snapshot>>,
    #[cfg(feature = "local")]
    pub sampled: Vec<crate::process::Snapshot>,
    /// How often `foreground` changed: a pane's launcher is looked for when it did (parts/ssh.rs `find`).
    #[cfg(feature = "local")]
    pub revision: u64,
}
pub type Panes = std::rc::Rc<std::cell::RefCell<Shared>>;

/// A discovered login stays owned while its sampled process is still the same one, in the same tty, including when it
/// stops and another process takes the foreground.
#[cfg(feature = "local")]
pub(crate) fn verified(sampled:&[crate::process::Snapshot],tty:u64,login:&messages::api::SshProcess)->bool {
    sampled.iter().any(|sample|sample.process==*login&&sample.tty==tty)
}

/// The same-account native process sample used to discover a pane's SSH launcher.
#[cfg(feature = "local")]
pub(crate) fn process(pid: u32) -> Option<crate::process::Snapshot> {
    crate::process::snapshot(pid).ok()
}
#[cfg(feature = "local")]
pub use openssh::{OpenSsh, peer};
#[cfg(feature = "local")]
pub(crate) use openssh::forwarded_agent;

pub type Future<T> = Pin<Box<dyn StdFuture<Output = io::Result<T>> + Send>>;

/// The build's transports and an opening's app questions: OpenSSH here, plus the app's Swift engine through helper/ssh.
pub type Open = fn(&messages::api::SshOpenParams, Ask) -> io::Result<Box<dyn Transport>>;

/// The build supplies SSH behavior once: opening and pure typed key inspection share the same SSH implementation.
#[derive(Clone)]
pub struct Provider {
    pub open: Arc<dyn Fn(&messages::api::SshOpenParams, Ask) -> io::Result<Box<dyn Transport>> + Send + Sync>,
    pub inspect: fn(&messages::api::SshKeyParams) -> io::Result<messages::api::SshKeyInfo>,
}
impl Default for Provider {
    fn default() -> Self {
        Self { open: Arc::new(open), inspect: |_| Err(io::Error::new(io::ErrorKind::Unsupported, "Key inspection is unavailable in this SSH build")) }
    }
}

#[cfg(feature = "local")]
impl Provider {
    /// A retained login's selected values belong to this opening's OpenSSH processes, not this helper's environment.
    pub(crate) fn with_session(self, environment: std::collections::BTreeMap<String, String>, directory: Option<std::path::PathBuf>, login: Option<Vec<String>>) -> Self {
        if environment.is_empty() && directory.is_none() && login.is_none() { return self; }
        let fallback = self.open;
        Self { open: Arc::new(move |params, ask| {
            if matches!(params.transport, messages::api::SshTransport::Openssh(_)) {
                Ok(Box::new(local_open(params)?.environment(environment.clone()).directory(directory.clone()).login(login.clone())) as Box<dyn Transport>)
            } else { fallback(params, ask) }
        }), inspect: self.inspect }
    }
}


/// One opening's questions to the app. Private keys stay with that app; a dropped question withdraws its sheet.
#[derive(Clone)]
pub struct Ask {
    parent: u64,
    state: Arc<Mutex<Queries>>,
    wake: Option<Arc<UnixStream>>,
}

#[derive(Default)]
struct Queries {
    closed: bool,
    next: u64,
    events: Vec<messages::api::Envelope>,
    answers: std::collections::BTreeMap<u64, Answer>,
}

#[derive(Default)]
struct Answer { outcome: Option<messages::api::Outcome>, waker: Option<Waker> }

impl Default for Ask {
    fn default() -> Self { Self { parent: 0, state: Arc::new(Mutex::new(Queries { closed: true, ..Queries::default() })), wake: None } }
}

impl Ask {
    pub(crate) fn new(parent: u64, wake: Option<UnixStream>) -> Self {
        Self { parent, state: Arc::new(Mutex::new(Queries::default())), wake: wake.map(Arc::new) }
    }

    /// The app's ssh.open call, identifying the host and login context of every question.
    pub fn parent(&self) -> u64 { self.parent }

    pub fn call<C: messages::api::Call>(&self, params: Vec<u8>) -> Future<C::Result>
    where C::Result: Send + 'static {
        let ask = self.clone();
        Box::pin(async move {
            let call = {
                let mut state = ask.state.lock().unwrap();
                if state.closed { return Err(io::Error::new(io::ErrorKind::Interrupted, "SSH questions closed")); }
                let call = state.next;
                state.next = call.checked_add(1).expect("SSH question number exhausted");
                state.answers.insert(call, Answer::default());
                state.events.push(messages::api::Envelope::Call(messages::api::EnvelopeCall { route: 0, call, part: C::PART, command: C::ID, params }));
                call
            };
            ask.wake();
            match (Question { ask, call }).await? {
                messages::api::Outcome::Ok(bytes) => C::read_result(&bytes).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "SSH question result does not read")),
                messages::api::Outcome::Error(error) => Err(io::Error::other(error)),
                _ => Err(io::Error::new(io::ErrorKind::Unsupported, "SSH question unsupported")),
            }
        })
    }

    fn wake(&self) { if let Some(wake) = &self.wake { let _ = (&**wake).write(&[1]); } }

    pub(crate) fn take(&self) -> Vec<messages::api::Envelope> { std::mem::take(&mut self.state.lock().unwrap().events) }

    pub(crate) fn answer(&self, result: messages::api::EnvelopeResult) {
        let waker = {
            let mut state = self.state.lock().unwrap();
            let Some(answer) = state.answers.get_mut(&result.call) else { return };
            if answer.outcome.is_some() { return; }
            answer.outcome = Some(result.outcome);
            answer.waker.take()
        };
        if let Some(waker) = waker { waker.wake(); }
    }

    pub(crate) fn close(&self) {
        let wakers = {
            let mut state = self.state.lock().unwrap();
            state.closed = true;
            state.events.clear();
            state.answers.values_mut().filter_map(|a| a.waker.take()).collect::<Vec<_>>()
        };
        for waker in wakers { waker.wake(); }
    }
}

struct Question { ask: Ask, call: u64 }
impl StdFuture for Question {
    type Output = io::Result<messages::api::Outcome>;
    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let mut state = self.ask.state.lock().unwrap();
        if state.closed {
            state.answers.remove(&self.call);
            return Poll::Ready(Err(io::Error::new(io::ErrorKind::Interrupted, "SSH questions closed")));
        }
        let answer = state.answers.get_mut(&self.call).expect("SSH question polled after completion");
        if let Some(outcome) = answer.outcome.take() {
            state.answers.remove(&self.call);
            Poll::Ready(Ok(outcome))
        } else {
            answer.waker = Some(context.waker().clone());
            Poll::Pending
        }
    }
}
impl Drop for Question {
    fn drop(&mut self) {
        let mut state = self.ask.state.lock().unwrap();
        if state.answers.remove(&self.call).is_some() && !state.closed {
            state.events.push(messages::api::Envelope::Cancel(messages::api::EnvelopeCancel { route: 0, call: self.call }));
            drop(state);
            self.ask.wake();
        }
    }
}

/// How long OpenSSH has to end its session after it was told to (SIGTERM) before it is killed.
#[cfg(feature = "local")]
const GRACE: Duration = Duration::from_secs(1);

/// OpenSSH: the params' command (none: `ssh`) to their destination; the in-process transport is not in this build.
#[cfg(feature = "local")]
pub fn open(params: &messages::api::SshOpenParams, _: Ask) -> io::Result<Box<dyn Transport>> {
    Ok(Box::new(local_open(params)?))
}

#[cfg(feature = "local")]
fn local_open(params: &messages::api::SshOpenParams) -> io::Result<OpenSsh> {
    let messages::api::SshTransport::Openssh(openssh) = &params.transport else {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "this helper is built without the in-process ssh (the app's Swift engine)"));
    };
    let command = if openssh.command.is_empty() { vec!["ssh".into()] } else { openssh.command.clone() };
    OpenSsh::new(command, params.destination.clone(), GRACE)
}

/// Without local processes there is no OpenSSH: ssh.open takes only the transport the build links (helper/ssh).
#[cfg(not(feature = "local"))]
pub fn open(_: &messages::api::SshOpenParams, _: Ask) -> io::Result<Box<dyn Transport>> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "this helper is built without local processes (OpenSSH)"))
}

/// How long a blocking wait on a host goes without progress (nothing read, written or done) before it gives up: a
/// step of ssh that moves no byte for a minute is not coming (TCP's own connect gives up in about two), while a slow
/// link still moves bytes (an install's upload may take minutes).
pub const QUIET: Duration = Duration::from_secs(60);
/// How long a typed login waits for the helper choice (019 SSHLauncherCommand.consentTimeout); the app closes a consent
/// sheet still open after it (`SSHCoordinator.consent`), whose late choice could connect nothing.
pub const CONSENT: Duration = Duration::from_secs(120);

/// Never silent (019 SSHLaunch): a login that ends without connecting because of the helper choice says why, and ends 130.
pub fn unchosen(timed_out: bool) -> i32 {
    let why = if timed_out { format!("no helper choice was made within {} seconds", CONSENT.as_secs()) } else { "the helper choice was cancelled".into() };
    eprintln!("Dispatch: ssh did not connect: {why}. Run ssh again to choose.");
    130
}

/// What ends the blocking waits of an opening (bootstrap.rs, view.rs) early: its cancel, a socket whose other end is
/// dropped when the opening is cancelled (none: never), and `QUIET`.
#[derive(Default)]
pub struct Stop(pub Vec<OwnedFd>);

/// A future's waker: makes its socket readable.
struct Woken(UnixStream);
impl Wake for Woken {
    fn wake(self: Arc<Self>) { let _ = (&self.0).write(&[1]); }
}

impl Stop {
    /// `fds`' readiness (driver's `io::wait`) within `timeout` ms; None: until one is ready, a `TimedOut` error past
    /// `QUIET`. An `Interrupted` error once cancelled.
    pub fn wait(&self,fds:&[(RawFd,bool)],timeout:Option<u64>)->io::Result<Vec<(bool,bool)>>{
        self.wait_on(&fds.iter().map(|&(fd,w)|(fd,true,w)).collect::<Vec<_>>(),timeout)
    }
    pub fn wait_on(&self,fds:&[(RawFd,bool,bool)],timeout:Option<u64>)->io::Result<Vec<(bool,bool)>>{
        let mut all=self.0.iter().map(|fd|(fd.as_raw_fd(),true,false)).collect::<Vec<_>>();
        all.extend_from_slice(fds);
        let since = Instant::now();
        for _ in 0.. {
            let left = QUIET.saturating_sub(since.elapsed());
            let ready = crate::io::wait_on(&all, Some(timeout.unwrap_or(left.as_millis() as u64)));
            if ready[..self.0.len()].iter().any(|ready|ready.0) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            if timeout.is_some() || ready.iter().any(|&(read, write)| read || write) {
                return Ok(ready[self.0.len()..].to_vec());
            }
            // Woken early by a signal: the wait goes on to `QUIET`.
            if left.is_zero() {
                return Err(io::Error::new(io::ErrorKind::TimedOut, format!("no progress in {} s", QUIET.as_secs())));
            }
        }
        unreachable!("stop wait loop ended")
    }

    /// Runs `future` to its end on this thread, unless stopped first: dropped then, which cancels what it started
    /// (`Transport::exec`).
    pub fn run<T>(&self, future: impl StdFuture<Output = io::Result<T>>) -> io::Result<T> {
        let (wake, woken) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        woken.set_nonblocking(true)?;
        let waker = Waker::from(Arc::new(Woken(wake)));
        let mut future = std::pin::pin!(future);
        for _ in 0.. {
            if let Poll::Ready(value) = future.as_mut().poll(&mut Context::from_waker(&waker)) {
                return value;
            }
            // The backend owns network deadlines; an app's trust/signing/login question may wait for the user.
            self.wait(&[(woken.as_raw_fd(), false)], Some(u64::MAX))?;
            let _ = (&woken).read(&mut [0; 64]);
        }
        unreachable!("future wait loop ended")
    }
}

/// Runs `future` to its end on this thread; the transport owns deadlines and the app may wait for a user decision.
pub fn wait<T>(future: impl StdFuture<Output = io::Result<T>>) -> io::Result<T> {
    Stop::default().run(future)
}

/// Sends `number` to the process `pid`, a child of this one not yet reaped (so its pid is not another's); one that
/// already ended is not an error.
#[cfg(feature = "local")]
/// Options for a command that rides the authenticated master at `master`: never a connection of its own (no master
/// of its own, a ProxyCommand that fails), so with the master gone the command fails instead of dialing the host again.
pub(crate) fn riding(master: &str) -> [&str; 14] {
    ["-F", "/dev/null", "-S", master, "-o", "ControlMaster=no", "-o", "ProxyCommand=/usr/bin/false", "-o", "BatchMode=yes", "-o", "ClearAllForwardings=yes", "-o", "ConnectTimeout=3"]
}

/// SendEnv precedes the riding block: peer() strips that exact suffix to resolve the login's own ssh_config.
#[cfg(feature = "local")]
pub(crate) fn channel_arguments(master: &str, environment: &std::collections::BTreeMap<String, String>) -> Vec<String> {
    send_environment(environment).into_iter().chain(riding(master).map(String::from)).collect()
}

/// The session environment an authentication command's ssh sends (SendEnv), never in any process's arguments (`ps`
/// shows those to every account): a new private file at `path` (mode 0600) of `export NAME='value'` lines, which the
/// command's /bin/sh reads and removes before anything else (the script line this returns; none for no values). A name
/// that is not a shell name is left out.
#[cfg(feature = "local")]
pub(crate) fn environment_file(path: &str, environment: &std::collections::BTreeMap<String, String>) -> io::Result<String> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let named = |name: &str| name.bytes().next().is_some_and(|b| b == b'_' || b.is_ascii_alphabetic()) && name.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric());
    let text: String = environment.iter().filter(|(name, _)| named(name)).map(|(name, value)| format!("export {name}={}\n", crate::bootstrap::quote(value))).collect();
    if text.is_empty() { return Ok(String::new()); }
    match std::fs::remove_file(path) { Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error), _ => {} }
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?.write_all(text.as_bytes())?;
    Ok(format!(". {0} && rm -f {0} || exit 1\n", crate::bootstrap::quote(path)))
}

pub(crate) fn signal(pid: u32, number: i32) -> io::Result<()> {
    unsafe extern "C" { fn kill(pid: i32, signal: i32) -> i32; }
    // SAFETY: kill takes two integers and touches no memory.
    if unsafe { kill(pid as i32, number) } == 0 { return Ok(()); }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(3) { Ok(()) } else { Err(error) } // ESRCH: already ended.
}

pub trait Transport: Send + Sync {
    /// One owned connection and exec channel. Dropping an opening future cancels that operation.
    fn exec(&self, command: String) -> Future<Channel>;
    /// A setup command is not yet a UDP carrier; do not resolve an address just to run it.
    fn exec_setup(&self, command: String) -> Future<Channel> { self.exec(command) }
    /// The successful helper channel alone needs its UDP address. Some transports already know it.
    fn locate_helper(&self, channel: Channel) -> Future<Channel> { Box::pin(async { Ok(channel) }) }
    /// One authenticated connection kept for terminals: ordinary SSH, nothing started on the host. Dropping the
    /// opening future cancels it. A transport without one (a test's fake host) refuses.
    fn connect(&self) -> Future<Connection> {
        Box::pin(async { Err(io::Error::new(io::ErrorKind::Unsupported, "this transport keeps no terminal connection")) })
    }
}

/// An ordinary SSH connection (no helper on the host): terminals opened on it, each on a PTY of its own, as a person's
/// ssh session has one. Its lease is readable once the connection ended (its state says how); dropping it closes the
/// connection and every terminal on it.
pub struct Connection {
    pub lease: Lease,
    /// The login shell, or `command`, on a new PTY of `term`, `cols` x `rows`.
    pub open: Box<dyn Fn(&str, u16, u16, Option<String>) -> Future<Shell> + Send + Sync>,
}

/// A terminal on the host: its PTY's bytes both ways on `channel` (its lease ends with the program; there is no end of
/// input), and its size set by `resize` (the newest wins).
pub struct Shell {
    pub channel: Channel,
    pub resize: Box<dyn Fn(u16, u16) -> io::Result<()> + Send>,
}

pub struct Channel {
    pub input: File,
    pub output: File,
    pub lease: Lease,
    /// The host's address as this connection reached it (behind NAT or a port forward, the host's own view differs);
    /// else why there is none: `relay::MULTIHOP` through a proxy or jump host that alone reaches the host, or what this
    /// side cannot tell.
    pub peer: Result<std::net::IpAddr, String>,
}

impl Channel {
    /// Sends input EOF, retaining replies and status. Drop any caller-created writer clones first.
    pub fn finish(self) -> io::Result<(File, Lease)> {
        let Self { input, output, mut lease, .. } = self;
        lease.eof()?;
        drop(output);
        Ok((input, lease))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Exit {
    Status(u32), Signal(String), Lost, Cancelled,
    /// Lost for good: what ended it only the user can settle (a host key that changed at a key re-exchange), so it is
    /// not tried again on its own (upstream MobileTransport HostConnection `lossError`).
    Refused,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub exit: Option<Exit>,
    /// The first 64 KiB, matching the mobile SSH engine's diagnostic bound; never protocol stdout.
    pub stderr: Vec<u8>,
}

/// As a tape row keeps it: how it ended, what it said, in the shared generated value tree.
impl State {
    pub(crate) fn row(&self) -> Vec<u8> {
        use crate::value as v;
        let exit = match &self.exit {
            None => v::null(),
            Some(Exit::Status(status)) => v::map(vec![("status", v::unsigned((*status).into()))]),
            Some(Exit::Signal(signal)) => v::map(vec![("signal", v::text(signal))]),
            Some(Exit::Lost) => v::text("lost"),
            Some(Exit::Cancelled) => v::text("cancelled"),
            Some(Exit::Refused) => v::text("refused"),
        };
        v::map(vec![("exit", exit), ("stderr", v::bytes(&self.stderr))]).encoded()
    }

    pub(crate) fn read(bytes: &[u8]) -> Option<State> {
        use crate::value as v;
        let owned = v::read(bytes).ok()?;
        let value = v::view(&owned);
        let exit = value.get("exit")?;
        let exit = if exit.is_null() { None } else { Some(match exit.string() {
            Some("lost") => Exit::Lost,
            Some("cancelled") => Exit::Cancelled,
            Some("refused") => Exit::Refused,
            _ => match (exit.get("status").and_then(v::View::unsigned), exit.get("signal").and_then(v::View::string)) {
                (Some(status), _) => Exit::Status(u32::try_from(status).ok()?),
                (_, Some(signal)) => Exit::Signal(signal.into()),
                _ => return None,
            },
        }) };
        Some(State { exit, stderr: value.get("stderr")?.bytes()?.to_vec() })
    }
}

#[cfg(feature="capture")]
impl crate::tape::Row for State{
    fn row(&self)->Vec<u8>{State::row(self)}
    fn read(bytes:&[u8])->Option<Self>{State::read(bytes)}
}

#[derive(Default)]
struct Inner { state: State, cancelled: bool, waker: Option<Waker> }

#[derive(Clone)]
/// A backend's bounded diagnostic and completion sink, paired with an owned lease.
pub struct Events { state: Arc<Mutex<Inner>>, output: Arc<Mutex<UnixStream>> }

pub struct Lease {
    state: Arc<Mutex<Inner>>,
    input: UnixStream,
    stop: Option<Box<dyn FnOnce() + Send>>,
    eof: Option<Box<dyn FnOnce() -> io::Result<()> + Send>>,
}

impl Lease {
    /// The backend owns completion and supplies cancellation and input EOF actions.
    /// Cancellation must eventually publish completion; process backends reap before publishing it.
    pub fn new(stop: impl FnOnce() + Send + 'static, eof: impl FnOnce() -> io::Result<()> + Send + 'static) -> io::Result<(Self, Events)> {
        let (input, output) = UnixStream::pair()?;
        input.set_nonblocking(true)?;
        output.set_nonblocking(true)?;
        let state = Arc::new(Mutex::new(Inner::default()));
        let events = Events { state: state.clone(), output: Arc::new(Mutex::new(output)) };
        Ok((Self { state, input, stop: Some(Box::new(stop)), eof: Some(Box::new(eof)) }, events))
    }

    pub(crate) fn eof(&mut self)->io::Result<()>{self.eof.take().expect("SSH channel has no input EOF owner")()}

    /// Readable when diagnostics or completion changed. State remains available after draining it.
    pub fn fd(&self) -> RawFd { self.input.as_raw_fd() }

    pub fn state(&mut self) -> io::Result<State> {
        let mut bytes = [0; 64];
        for _ in 0.. {
            match self.input.read(&mut bytes) {
                Ok(0) => { assert!(self.state.lock().unwrap().state.exit.is_some(), "SSH backend ended without completion"); break; }
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        Ok(self.state.lock().unwrap().state.clone())
    }

    fn request(&mut self) {
        if let Some(stop) = self.stop.take() {
            {
                let mut inner = self.state.lock().unwrap();
                if inner.state.exit.is_none() { inner.cancelled = true; }
            }
            stop();
        }
    }

    /// Requests cancellation and resolves only after the backend ended (and a process was reaped).
    pub async fn close(&mut self) -> io::Result<Exit> {
        self.request();
        std::future::poll_fn(|context| {
            let mut inner = self.state.lock().unwrap();
            match &inner.state.exit {
                Some(exit) => Poll::Ready(Ok(exit.clone())),
                None => { inner.waker = Some(context.waker().clone()); Poll::Pending }
            }
        }).await
    }
}

impl Drop for Lease { fn drop(&mut self) { self.request(); } }

impl Events {
    fn wake(&self) {
        let waker = self.state.lock().unwrap().waker.take();
        if let Some(waker) = waker { waker.wake(); }
        for _ in 0.. {
            match self.output.lock().unwrap().write(&[1]) {
                Ok(count) => { assert_eq!(count, 1, "SSH notification wrote a partial byte"); break; }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                // Full: already readable. Closed: its owner cancelled and no longer reads notifications.
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset | io::ErrorKind::NotConnected) => break,
                Err(e) => panic!("SSH notification failed: {e}"),
            }
        }
    }

    /// Appends diagnostics up to the shared bound and notifies the lease's readers.
    pub fn stderr(&self, bytes: &[u8]) {
        let mut inner = self.state.lock().unwrap();
        let count = bytes.len().min(65_536 - inner.state.stderr.len());
        inner.state.stderr.extend_from_slice(&bytes[..count]);
        drop(inner);
        if count > 0 { self.wake(); }
    }

    /// Publishes exactly one completion, preserving a preceding local cancellation.
    pub fn finish(&self, exit: Exit) {
        let mut inner = self.state.lock().unwrap();
        assert!(inner.state.exit.is_none(), "SSH backend completed twice");
        inner.state.exit = Some(if inner.cancelled { Exit::Cancelled } else { exit });
        drop(inner);
        self.wake();
    }
}

impl AsRawFd for Lease{fn as_raw_fd(&self)->RawFd{self.fd()}}

/// Completion is the backend's raw diagnostics/status, with ownership retained through its final observation.
pub(crate) trait Completion{
    fn state(&mut self)->io::Result<State>;
    fn wait(&mut self,stop:&Stop)->io::Result<()>;
}
impl Completion for Lease{
    fn state(&mut self)->io::Result<State>{Lease::state(self)}
    fn wait(&mut self,stop:&Stop)->io::Result<()>{stop.wait(&[(self.fd(),false)],None).map(drop)}
}
impl Completion for crate::io::Resource<Lease>{
    fn state(&mut self)->io::Result<State>{self.effect("state",crate::value::null(),|lease|Ok(lease.state()?.row()),|bytes|State::read(bytes).ok_or_else(||io::ErrorKind::InvalidData.into()))}
    fn wait(&mut self,stop:&Stop)->io::Result<()>{self.wait(false,|lease|stop.wait(&[(lease.fd(),false)],None)).map(drop)
    }
}
impl crate::io::Resource<Lease>{
    pub(crate) fn eof(&mut self)->io::Result<()>{self.effect("eof",crate::value::null(),|lease|{lease.eof()?;Ok(Vec::new())},crate::io::unit)}
}

/// The same owned channel streams continue through a reactor's final write and SSH release.
pub(crate) struct Stream{
    pub input:crate::io::Resource<File>,pub output:crate::io::Resource<File>,pub lease:Option<crate::io::Resource<Lease>>,
}
impl Stream{
    pub(crate) fn finish(mut self)->io::Result<(crate::io::Resource<File>,Option<crate::io::Resource<Lease>>)>{
        let eof=self.lease.as_mut().map_or(Ok(()),crate::io::Resource::<Lease>::eof);
        let closed=self.output.close(||{});
        if let Err(error)=eof.and(closed){let _=self.input.close(||{});if let Some(lease)=&mut self.lease{let _=lease.close(||{});}return Err(error)}
        Ok((self.input,self.lease))
    }
}
