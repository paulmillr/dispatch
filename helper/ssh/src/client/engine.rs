//! The app's SSH engine behind a C ABI (user 18 Nov: upstream 0.1.10's Swift engine, Mobile/Transport Sources/SSHEngine,
//! in place of russh). The app registers its table once (`dispatch_helper_ssh_engine`, Mobile/Transport
//! `HelperSSHEngine.swift`); the helper calls it, and it answers through the `dispatch_ssh_*` functions below. The
//! contract is upstream's seam (Mobile/Transport/Sources/MobileTransport/Engine.swift): every operation ends with exactly
//! one last callback (connect: `connected`, then `disconnected` once after a success; a login: `auth_done`; a channel:
//! `opened` when it failed, else `exited`); questions (host key, signature, prompts) carry the engine's handle, answered
//! exactly once through the table; callbacks may come from any thread, even inside the starting call.
use super::error::{Code, Failure};
use std::ffi::{CStr, CString, c_char, c_void};
use std::future::Future;
use std::os::fd::RawFd;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Borrowed UTF-8 for one engine call. Null data distinguishes an absent field from an empty one.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Bytes<'a> {
    data: *const u8,
    count: usize,
    borrow: std::marker::PhantomData<&'a str>,
}

fn bytes(value: &str) -> Bytes<'_> {
    Bytes { data: value.as_ptr(), count: value.len(), borrow: std::marker::PhantomData }
}

fn optional(value: Option<&str>) -> Bytes<'_> {
    value.map(bytes).unwrap_or(Bytes { data: std::ptr::null(), count: 0, borrow: std::marker::PhantomData })
}

#[cfg(any(test, feature = "openssh-engine"))]
impl<'a> Bytes<'a> {
    pub(crate) fn as_str(self) -> Option<&'a str> {
        if self.data.is_null() { return None }
        // SAFETY: only bytes() constructs a present value, borrowing a valid str for 'a.
        Some(unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(self.data, self.count)) })
    }
}

/// The engine's operations, as the app gives them (`DispatchSshEngine` in dispatch_helper.h). `context` is passed back
/// to each; handles (session, key, shell, question) are the engine's, tokens (`*mut c_void` last arguments) the helper's.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Table {
    pub context: *mut c_void,
    /// host, port, handshake timeout ms, keepalive ms (0: none), keepalives unanswered before the end, connect token.
    pub connect: unsafe extern "C" fn(*mut c_void, *const c_char, u16, u32, u32, u32, *mut c_void),
    /// The connect's owner is gone (an opening cancelled): stop it and close its socket; `connected` still comes once
    /// (Cancelled, or a session the helper releases). A connect token already answered is ignored.
    pub cancel_connect: unsafe extern "C" fn(*mut c_void, *mut c_void),
    pub answer_host_key: unsafe extern "C" fn(*mut c_void, *mut c_void, bool),
    /// DISCONNECT by application, at once; `disconnected` follows.
    pub close: unsafe extern "C" fn(*mut c_void, *mut c_void),
    /// The helper's last use of a session (closes it if still open).
    pub release: unsafe extern "C" fn(*mut c_void, *mut c_void),
    /// The server's address (NUL-terminated text written into the buffer); 0: none.
    pub peer: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_char, usize) -> usize,
    pub auth_password: unsafe extern "C" fn(*mut c_void, *mut c_void, Bytes<'_>, Bytes<'_>, *mut c_void),
    /// session, user, a key from `parse_key`, direct, login token.
    pub auth_key: unsafe extern "C" fn(*mut c_void, *mut c_void, Bytes<'_>, *mut c_void, bool, *mut c_void),
    /// session, user, the public key's wire blob, direct, login token (signatures asked with `dispatch_ssh_sign`).
    pub auth_signer: unsafe extern "C" fn(*mut c_void, *mut c_void, Bytes<'_>, *const u8, usize, bool, *mut c_void),
    pub auth_keyboard_interactive: unsafe extern "C" fn(*mut c_void, *mut c_void, Bytes<'_>, *mut c_void),
    /// A signature question's answer: the raw signature, or NULL: declined.
    pub answer_signature: unsafe extern "C" fn(*mut c_void, *mut c_void, *const u8, usize),
    /// A prompt question's answers, one per prompt, or NULL: cancelled.
    pub answer_prompt: unsafe extern "C" fn(*mut c_void, *mut c_void, *const Bytes<'_>, usize),
    pub exec: unsafe extern "C" fn(*mut c_void, *mut c_void, Bytes<'_>, *mut c_void),
    /// session, term, columns, rows, the command (NULL: the login shell), channel token; returns the shell's control.
    pub shell: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_char, u32, u32, Bytes<'_>, *mut c_void) -> *mut c_void,
    pub resize: unsafe extern "C" fn(*mut c_void, *mut c_void, u32, u32),
    pub release_shell: unsafe extern "C" fn(*mut c_void, *mut c_void),
    /// file, its length, passphrase (NULL: none), parse token (`dispatch_ssh_key_parsed`, inside the call); the key or NULL.
    pub parse_key: unsafe extern "C" fn(*mut c_void, *const u8, usize, Bytes<'_>, *mut c_void) -> *mut c_void,
    pub release_key: unsafe extern "C" fn(*mut c_void, *mut c_void),
    /// Upstream KeyLogins (key-logins.json, the app's): does this key go direct first at host, port, user?
    pub direct_login: unsafe extern "C" fn(*mut c_void, *const c_char, u16, Bytes<'_>, Bytes<'_>) -> bool,
    /// How the key fared there (`Login`).
    pub login_answered: unsafe extern "C" fn(*mut c_void, *const c_char, u16, Bytes<'_>, Bytes<'_>, i32),
}
// SAFETY: the engine's contract: its operations may be called from any thread.
unsafe impl Send for Table {}
unsafe impl Sync for Table {}

/// How a key fared at a site, for KeyLogins (`login_answered`).
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Login {
    DirectLoggedIn = 0,
    DirectRefused = 1,
    /// The signer declined (or the question was withdrawn).
    DirectWithdrawn = 2,
    /// The connection ended, or no answer in time.
    DirectUnanswered = 3,
    /// Asked first, then logged in.
    LoggedIn = 4,
    /// Asked first and logged in right after its direct request was refused on this connection.
    LoggedInAfterRefusal = 5,
}

/// The registered engine; a test gives its own.
#[derive(Clone, Copy)]
pub struct Engine(pub &'static Table);

static REGISTERED: OnceLock<Engine> = OnceLock::new();

impl Engine {
    /// The app's engine, if it registered one.
    pub fn registered() -> Option<Engine> { REGISTERED.get().copied() }
    fn ctx(&self) -> *mut c_void { self.0.context }
}

/// Registers the app's engine (once per process; a second table is refused: false).
///
/// # Safety
/// `table` points to a table valid for the process's life, its operations as dispatch_helper.h says.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispatch_helper_ssh_engine(table: *const Table) -> bool {
    // SAFETY: the caller's contract above.
    let Some(table) = (unsafe { table.as_ref() }) else { return false };
    REGISTERED.set(Engine(table)).is_ok()
}

fn text(value: *const c_char) -> String {
    if value.is_null() { return String::new(); }
    // SAFETY: the engine passes NUL-terminated text valid during the call.
    unsafe { CStr::from_ptr(value) }.to_string_lossy().into_owned()
}
fn c(value: &str, field: &str) -> Result<CString, Failure> {
    CString::new(value).map_err(|_| Failure::new(Code::Protocol, format!("SSH {field} contains a NUL byte")))
}
fn failure(code: i32, message: *const c_char) -> Failure { Failure::new(Code::from_raw(code), text(message)) }

/// One value, set once from any thread, awaited once.
pub(crate) struct Slot<T>(Mutex<(Option<T>, Option<Waker>)>);
impl<T> Slot<T> {
    pub(crate) fn new() -> Arc<Self> { Arc::new(Slot(Mutex::new((None, None)))) }
    pub(crate) fn set(&self, value: T) {
        let waker = { let mut slot = self.0.lock().unwrap(); slot.0 = Some(value); slot.1.take() };
        if let Some(waker) = waker { waker.wake(); }
    }
    pub(crate) async fn get(self: Arc<Self>) -> T {
        std::future::poll_fn(|context| {
            let mut slot = self.0.lock().unwrap();
            match slot.0.take() { Some(value) => Poll::Ready(value), None => { slot.1 = Some(context.waker().clone()); Poll::Pending } }
        }).await
    }
}

/// Runs a question's future to its end on a thread of its own (the engine waits for the answer without blocking).
fn answer_later<T: Send + 'static>(question: BoxFuture<T>, answer: impl FnOnce(T) + Send + 'static) {
    std::thread::Builder::new().name("dispatch-ssh-question".into()).spawn(move || answer(block_on(question))).expect("question thread");
}

pub(crate) fn block_on<T>(future: impl Future<Output = T>) -> T {
    struct Unpark(std::thread::Thread);
    impl std::task::Wake for Unpark { fn wake(self: Arc<Self>) { self.0.unpark(); } }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut future = std::pin::pin!(future);
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut Context::from_waker(&waker)) { return value; }
        std::thread::park();
    }
}

/// The server's host key as the trust question shows it (upstream EngineHostKey).
#[derive(Clone, Debug)]
pub struct HostKey {
    pub algorithm: String,
    /// `SHA256:` plus unpadded base64, as `ssh-keygen -lf` prints it.
    pub fingerprint: String,
    /// `<type> <base64 of the wire blob>`.
    pub openssh: String,
}

/// What a session asks its owner.
pub trait SessionEvents: Send + Sync + 'static {
    /// Trust this host key? May take as long as the user needs (the handshake deadline pauses).
    fn host_key(&self, key: HostKey) -> BoxFuture<bool>;
    /// The connection ended. Called exactly once, and only for a session whose connect succeeded.
    fn disconnected(&self, code: Code, message: String);
}

pub struct ConnectOptions {
    pub engine: Engine,
    pub host: String,
    pub port: u16,
    /// Handshake deadline, excluding the time the host key decision takes.
    pub timeout: Duration,
    pub keepalive_interval: Duration,
    pub keepalive_max: usize,
}

#[derive(Debug)]
pub enum AuthOutcome {
    Success,
    /// `remaining`: bit 0 password, 1 publickey, 2 keyboard-interactive, 3 hostbased.
    Failure { remaining: u32, partial: bool },
    Error(Failure),
}

#[derive(Clone, Debug)]
pub struct Prompt {
    pub text: String,
    pub echo: bool,
}

/// A signer: the bytes to sign, the raw signature or None (declined).
pub type SignCallback = Box<dyn Fn(Vec<u8>) -> BoxFuture<Option<Vec<u8>>> + Send + Sync>;
type PromptCallback = Box<dyn Fn(String, String, Vec<Prompt>) -> BoxFuture<Option<Vec<String>>> + Send + Sync>;

/// A connect in flight and then the session's events (the connect token).
struct Connecting {
    engine: Engine,
    events: Arc<dyn SessionEvents>,
    state: Mutex<ConnectState>,
    connected: Arc<Slot<Result<usize, Failure>>>,
}
#[derive(Default)]
struct ConnectState { reported: bool, ended: bool, abandoned: bool }

/// A connected session; released when its last reference drops.
pub struct Session {
    engine: Engine,
    handle: usize,
    peer: Option<std::net::SocketAddr>,
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: the session handle is the engine's, used no more after this.
        unsafe { (self.engine.0.release)(self.engine.ctx(), self.handle as *mut c_void) }
    }
}

/// Abandons a connect whose future dropped: the engine stops it, and a session that comes later is released at once.
struct Abandon(Option<Arc<Connecting>>);
impl Drop for Abandon {
    fn drop(&mut self) {
        let Some(connecting) = self.0.take() else { return };
        let answered = { let mut state = connecting.state.lock().unwrap(); state.abandoned = true; state.reported };
        let engine = connecting.engine;
        // SAFETY: the token is the connect's (kept alive here); the engine ignores one already answered.
        if !answered { unsafe { (engine.0.cancel_connect)(engine.ctx(), Arc::as_ptr(&connecting) as *mut c_void) } }
    }
}

impl Session {
    pub async fn connect(options: ConnectOptions, events: Arc<dyn SessionEvents>) -> Result<Arc<Session>, Failure> {
        let host = c(&options.host, "host")?;
        let engine = options.engine;
        let connecting = Arc::new(Connecting { engine, events, state: Mutex::default(), connected: Slot::new() });
        let mut abandon = Abandon(Some(connecting.clone()));
        let token = Arc::into_raw(connecting.clone()) as *mut c_void;
        let millis = |d: Duration| u32::try_from(d.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: the table's contract; the token is released by the engine's last connect callback.
        unsafe { (engine.0.connect)(engine.ctx(), host.as_ptr(), options.port, millis(options.timeout), millis(options.keepalive_interval),
            u32::try_from(options.keepalive_max).unwrap_or(u32::MAX), token) };
        let handle = connecting.connected.clone().get().await?;
        abandon.0 = None;
        let mut buffer = [0 as c_char; 256];
        // SAFETY: the buffer's size is given; the engine writes NUL-terminated text into it.
        let count = unsafe { (engine.0.peer)(engine.ctx(), handle as *mut c_void, buffer.as_mut_ptr(), buffer.len()) };
        let peer = (count > 0).then(|| text(buffer.as_ptr())).and_then(|address| address.parse::<std::net::IpAddr>().ok())
            .map(|ip| std::net::SocketAddr::new(ip, options.port));
        Ok(Arc::new(Session { engine, handle, peer }))
    }

    fn handle(&self) -> *mut c_void { self.handle as *mut c_void }

    /// DISCONNECT by application; `disconnected` follows.
    pub fn close(&self) {
        // SAFETY: a live session handle.
        unsafe { (self.engine.0.close)(self.engine.ctx(), self.handle()) }
    }

    pub fn peer(&self) -> Option<std::net::SocketAddr> { self.peer }

    async fn login(&self, start: impl FnOnce(*mut c_void), sign: Option<SignCallback>, prompt: Option<PromptCallback>) -> AuthOutcome {
        let login = Arc::new(Logging { engine: self.engine, done: Slot::new(), sign, prompt });
        start(Arc::into_raw(login.clone()) as *mut c_void);
        login.done.clone().get().await
    }

    pub async fn auth_password(&self, user: &str, password: &str) -> AuthOutcome {
        // SAFETY: a live session; the token is released by `dispatch_ssh_auth_done`.
        self.login(|token| unsafe { (self.engine.0.auth_password)(self.engine.ctx(), self.handle(), bytes(user), bytes(password), token) }, None, None).await
    }

    /// A key the engine parsed; `direct`: the signed request without the query (upstream 00bcfa5).
    pub async fn auth_key(&self, user: &str, key: &Key, direct: bool) -> AuthOutcome {
        // SAFETY: a live session and key.
        self.login(|token| unsafe { (self.engine.0.auth_key)(self.engine.ctx(), self.handle(), bytes(user), key.handle as *mut c_void, direct, token) }, None, None).await
    }

    /// `public`: the key's wire blob (Ed25519 or ECDSA); `sign` answers each signature asked.
    pub async fn auth_signer(&self, user: &str, public: &[u8], direct: bool, sign: SignCallback) -> AuthOutcome {
        // SAFETY: a live session; the blob is valid during the call.
        self.login(|token| unsafe { (self.engine.0.auth_signer)(self.engine.ctx(), self.handle(), bytes(user), public.as_ptr(), public.len(), direct, token) }, Some(sign), None).await
    }

    pub async fn auth_keyboard_interactive<F>(&self, user: &str, prompt: F) -> AuthOutcome
    where F: Fn(String, String, Vec<Prompt>) -> BoxFuture<Option<Vec<String>>> + Send + Sync + 'static {
        // SAFETY: a live session.
        self.login(|token| unsafe { (self.engine.0.auth_keyboard_interactive)(self.engine.ctx(), self.handle(), bytes(user), token) }, None, Some(Box::new(prompt))).await
    }
}

/// Where a key logs in: the host as the app names it, the port, the user, the key (its public OpenSSH line).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site { pub host: String, pub port: u16, pub user: String, pub key: String }

impl Engine {
    /// KeyLogins (the app's): whether this key goes direct first at `site`.
    pub fn direct(&self, site: &Site) -> bool {
        let Ok(host) = c(&site.host, "host") else { return false };
        // SAFETY: the table's contract.
        unsafe { (self.0.direct_login)(self.ctx(), host.as_ptr(), site.port, bytes(&site.user), bytes(&site.key)) }
    }
    pub fn answered(&self, site: &Site, login: Login) {
        let Ok(host) = c(&site.host, "host") else { return };
        // SAFETY: the table's contract.
        unsafe { (self.0.login_answered)(self.ctx(), host.as_ptr(), site.port, bytes(&site.user), bytes(&site.key), login as i32) }
    }
}

impl Login {
    /// A direct attempt's outcome (upstream DirectKeyAnswer): an error is the signer declining (withdrawn) or, the
    /// connection ended or no answer in time, unanswered.
    pub fn of_direct(outcome: &AuthOutcome) -> Self {
        match outcome {
            AuthOutcome::Success => Self::DirectLoggedIn,
            AuthOutcome::Failure { .. } => Self::DirectRefused,
            AuthOutcome::Error(failure) if matches!(failure.code, Code::Timeout | Code::Closed) => Self::DirectUnanswered,
            AuthOutcome::Error(_) => Self::DirectWithdrawn,
        }
    }
}

/// A login in flight (the login token).
struct Logging {
    engine: Engine,
    done: Arc<Slot<AuthOutcome>>,
    sign: Option<SignCallback>,
    prompt: Option<PromptCallback>,
}

/// A key the engine parsed, released with its last reference.
pub struct Key {
    engine: Engine,
    handle: usize,
    pub algorithm: String,
    /// The OpenSSH public key line (with the file's comment, if any).
    pub public: String,
    pub fingerprint: String,
}
impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the key handle is the engine's, used no more after this.
        unsafe { (self.engine.0.release_key)(self.engine.ctx(), self.handle as *mut c_void) }
    }
}
struct Parsing { result: Option<Result<(String, String, String), Failure>> }

impl Engine {
    /// Parses a private key file (OpenSSH, PEM, PKCS#8), synchronously.
    pub fn parse_key(&self, file: &[u8], passphrase: Option<&str>) -> Result<Arc<Key>, Failure> {
        let mut parsing = Parsing { result: None };
        // SAFETY: the table's contract; the token lives through the call, which reports into it.
        let handle = unsafe { (self.0.parse_key)(self.ctx(), file.as_ptr(), file.len(), optional(passphrase),
            (&mut parsing as *mut Parsing).cast()) };
        match parsing.result.take() {
            Some(Ok((algorithm, public, fingerprint))) if !handle.is_null() => Ok(Arc::new(Key { engine: *self, handle: handle as usize, algorithm, public, fingerprint })),
            Some(Err(failure)) => Err(failure),
            _ => Err(Failure::new(Code::InvalidKey, "the SSH engine did not parse the key")),
        }
    }
}

/// How a remote command ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Exit {
    Status(u32),
    Signal(String),
    /// The channel or connection went away without a status.
    Lost,
    /// The server refused the exec request (the engine's message): nothing ran.
    Refused(String),
}

pub trait ExecEvents: Send + Sync + 'static {
    /// The command's stderr, as it arrives.
    fn stderr(&self, bytes: &[u8]);
    /// Called exactly once, after the channel closed, as the last call.
    fn exited(&self, exit: Exit);
}

/// A channel in flight (the channel token): `opened`, then `stderr`s and `exited`.
struct Opening { opened: Arc<Slot<Result<RawFd, Failure>>>, events: Arc<dyn ExecEvents> }

/// Runs `command` on a new session channel and returns the caller's end of the engine's socketpair (stdin writes,
/// stdout reads; half-close sends EOF), handed over once the exec request is sent (upstream 00bcfa5).
pub async fn exec(session: &Session, command: &str, events: Arc<dyn ExecEvents>) -> Result<RawFd, Failure> {
    let opening = Arc::new(Opening { opened: Slot::new(), events });
    // SAFETY: a live session; the token is released by the channel's last callback.
    unsafe { (session.engine.0.exec)(session.engine.ctx(), session.handle(), bytes(command), Arc::into_raw(opening.clone()) as *mut c_void) };
    opening.opened.clone().get().await
}

/// A running interactive shell's control side.
pub struct Shell { engine: Engine, handle: usize }
// SAFETY: the engine's shell control may be called from any thread.
unsafe impl Send for Shell {}
unsafe impl Sync for Shell {}
impl Drop for Shell {
    fn drop(&mut self) {
        // SAFETY: the shell handle is the engine's, used no more after this.
        unsafe { (self.engine.0.release_shell)(self.engine.ctx(), self.handle as *mut c_void) }
    }
}

/// The login shell, or `command`, on a PTY of `term`, `cols` x `rows`: its socket and its control.
pub async fn terminal(session: &Session, term: &str, cols: u32, rows: u32, command: Option<&str>, events: Arc<dyn ExecEvents>) -> Result<(RawFd, Shell), Failure> {
    let opening = Arc::new(Opening { opened: Slot::new(), events });
    let term = c(term, "terminal type")?;
    // SAFETY: a live session; the token is released by the channel's last callback.
    let handle = unsafe { (session.engine.0.shell)(session.engine.ctx(), session.handle(), term.as_ptr(), cols.max(1), rows.max(1),
        optional(command), Arc::into_raw(opening.clone()) as *mut c_void) };
    let shell = Shell { engine: session.engine, handle: handle as usize };
    let fd = opening.opened.clone().get().await?;
    Ok((fd, shell))
}

/// A shell's window changes: the engine sends them in order, the latest wins (upstream EngineShell.resize).
pub struct Resizer(Mutex<Option<Shell>>);
impl Resizer {
    pub fn new() -> Resizer { Resizer(Mutex::new(None)) }
    pub fn attach(&self, shell: Shell) { *self.0.lock().unwrap() = Some(shell); }
    pub fn resize(&self, cols: u32, rows: u32) {
        if let Some(shell) = &*self.0.lock().unwrap() {
            // SAFETY: a live shell handle.
            unsafe { (shell.engine.0.resize)(shell.engine.ctx(), shell.handle as *mut c_void, cols.max(1), rows.max(1)) }
        }
    }
}

// The engine's answers.

/// A connect's host key question.
///
/// # Safety
/// `connect` is a live connect token; strings NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispatch_ssh_host_key(connect: *mut c_void, algorithm: *const c_char, fingerprint: *const c_char, openssh: *const c_char, question: *mut c_void) {
    // SAFETY: the token is a live Arc<Connecting> the engine holds.
    let connecting = unsafe { borrow::<Connecting>(connect) };
    let key = HostKey { algorithm: text(algorithm), fingerprint: text(fingerprint), openssh: text(openssh) };
    let (engine, question) = (connecting.engine, question as usize);
    if connecting.state.lock().unwrap().abandoned {
        // SAFETY: the question is the engine's, answered once.
        return unsafe { (engine.0.answer_host_key)(engine.ctx(), question as *mut c_void, false) };
    }
    // SAFETY: as above.
    answer_later(connecting.events.host_key(key), move |trust| unsafe { (engine.0.answer_host_key)(engine.ctx(), question as *mut c_void, trust) });
}

/// A connect's end: the session, or NULL and why.
///
/// # Safety
/// `connect` is a live connect token.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispatch_ssh_connected(connect: *mut c_void, session: *mut c_void, code: i32, message: *const c_char) {
    // SAFETY: as dispatch_ssh_host_key.
    let connecting = unsafe { borrow::<Connecting>(connect) };
    let (release, abandoned) = {
        let mut state = connecting.state.lock().unwrap();
        state.reported = true;
        (session.is_null() || state.ended, state.abandoned)
    };
    if !session.is_null() && abandoned {
        // SAFETY: the engine's new session, which nobody awaits any more.
        unsafe { (connecting.engine.0.release)(connecting.engine.ctx(), session) };
    } else {
        connecting.connected.set(if session.is_null() { Err(failure(code, message)) } else { Ok(session as usize) });
    }
    // SAFETY: the engine's last call for this token (a failure, or after its `disconnected`).
    if release { unsafe { drop(Arc::from_raw(connect as *const Connecting)) } }
}

/// A connected session ended (once).
///
/// # Safety
/// `connect` is the session's connect token.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispatch_ssh_disconnected(connect: *mut c_void, code: i32, message: *const c_char) {
    // SAFETY: as dispatch_ssh_host_key.
    let connecting = unsafe { borrow::<Connecting>(connect) };
    let release = { let mut state = connecting.state.lock().unwrap(); state.ended = true; state.reported };
    connecting.events.disconnected(Code::from_raw(code), text(message));
    // SAFETY: the engine's last call for this token.
    if release { unsafe { drop(Arc::from_raw(connect as *const Connecting)) } }
}

/// A login's signature question: the bytes to sign.
///
/// # Safety
/// `login` is a live login token; `data` valid for `count` bytes during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispatch_ssh_sign(login: *mut c_void, data: *const u8, count: usize, question: *mut c_void) {
    // SAFETY: the engine's contract.
    let login = unsafe { borrow::<Logging>(login) };
    let (engine, question) = (login.engine, question as usize);
    let data = if count == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(data, count) }.to_vec() };
    // SAFETY (both answers): the question is the engine's, answered once; the signature lives through the call.
    let declined = move || unsafe { (engine.0.answer_signature)(engine.ctx(), question as *mut c_void, std::ptr::null(), 0) };
    let Some(sign) = &login.sign else { return declined() };
    answer_later(sign(data), move |signature| match signature {
        Some(signature) => unsafe { (engine.0.answer_signature)(engine.ctx(), question as *mut c_void, signature.as_ptr(), signature.len()) },
        None => declined(),
    });
}

/// A keyboard-interactive round's prompts.
///
/// # Safety
/// `login` is a live login token; `texts` and `echo` hold `count` items during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispatch_ssh_prompt(login: *mut c_void, name: *const c_char, instruction: *const c_char, texts: *const *const c_char,
                                             echo: *const bool, count: usize, question: *mut c_void) {
    // SAFETY: the engine's contract.
    let login = unsafe { borrow::<Logging>(login) };
    let (engine, question) = (login.engine, question as usize);
    let prompts = (0..count).map(|i| Prompt { text: text(unsafe { *texts.add(i) }), echo: unsafe { *echo.add(i) } }).collect();
    // SAFETY (both answers): the question is the engine's, answered once; the answers live through the call.
    let cancel = move || unsafe { (engine.0.answer_prompt)(engine.ctx(), question as *mut c_void, std::ptr::null(), 0) };
    let Some(prompt) = &login.prompt else { return cancel() };
    answer_later(prompt(text(name), text(instruction), prompts), move |answers| match answers {
        Some(mut answers) => {
            let values: Vec<_> = answers.iter().map(|answer| bytes(answer)).collect();
            unsafe { (engine.0.answer_prompt)(engine.ctx(), question as *mut c_void, values.as_ptr(), values.len()) }
            for answer in &mut answers { crate::transport::zero_string(answer); }
        }
        None => cancel(),
    });
}

/// A login's end: 0 logged in, 1 refused (`remaining` methods, `partial`), else the error code and message.
///
/// # Safety
/// `login` is a live login token, released by this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispatch_ssh_auth_done(login: *mut c_void, outcome: i32, remaining: u32, partial: bool, message: *const c_char) {
    // SAFETY: the engine's last call for this token.
    let login = unsafe { Arc::from_raw(login as *const Logging) };
    login.done.set(match outcome {
        0 => AuthOutcome::Success,
        1 => AuthOutcome::Failure { remaining, partial },
        code => AuthOutcome::Error(failure(code, message)),
    });
}

/// A key file parsed (inside `parse_key`): 0 and its algorithm, public line and fingerprint, else the error.
///
/// # Safety
/// `parse` is the live parse token of the call in progress.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispatch_ssh_key_parsed(parse: *mut c_void, code: i32, message: *const c_char, algorithm: *const c_char, public: *const c_char, fingerprint: *const c_char) {
    // SAFETY: the token points to the caller's Parsing, alive during parse_key.
    let parsing = unsafe { &mut *parse.cast::<Parsing>() };
    parsing.result = Some(if code == 0 { Ok((text(algorithm), text(public), text(fingerprint))) } else { Err(failure(code, message)) });
}

/// A channel opened (its socket, the caller's from now on) or failed (`fd` -1: why; the last call).
///
/// # Safety
/// `channel` is a live channel token.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispatch_ssh_opened(channel: *mut c_void, fd: i32, code: i32, message: *const c_char) {
    if fd < 0 {
        // SAFETY: the engine's last call for this token.
        let opening = unsafe { Arc::from_raw(channel as *const Opening) };
        return opening.opened.set(Err(failure(code, message)));
    }
    // SAFETY: the engine's contract.
    unsafe { borrow::<Opening>(channel) }.opened.set(Ok(fd));
}

/// Stderr of a channel's command.
///
/// # Safety
/// `channel` is a live channel token; `data` valid for `count` bytes during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispatch_ssh_stderr(channel: *mut c_void, data: *const u8, count: usize) {
    if count == 0 { return; }
    // SAFETY: the engine's contract.
    unsafe { borrow::<Opening>(channel) }.events.stderr(unsafe { std::slice::from_raw_parts(data, count) });
}

/// How a channel ended: kind 0 status, 1 signal (`words` its name), 2 lost, 3 refused (`words` the engine's message).
///
/// # Safety
/// `channel` is a live channel token, released by this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispatch_ssh_exited(channel: *mut c_void, kind: i32, status: u32, words: *const c_char) {
    // SAFETY: the engine's last call for this token.
    let opening = unsafe { Arc::from_raw(channel as *const Opening) };
    opening.events.exited(match kind { 0 => Exit::Status(status), 1 => Exit::Signal(text(words)), 3 => Exit::Refused(text(words)), _ => Exit::Lost });
}

/// A token the engine still holds, borrowed for one callback.
///
/// # Safety
/// `token` came from `Arc::into_raw` of a `T` not yet released.
unsafe fn borrow<'a, T>(token: *mut c_void) -> &'a T { unsafe { &*(token as *const T) } }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_fields_preserve_nuls_and_distinguish_absent_from_empty() {
        let value = "ü\0secret\0";
        assert_eq!(bytes(value).as_str(), Some(value));
        assert_eq!(optional(Some(value)).as_str(), Some(value));
        assert_eq!(optional(Some("")).as_str(), Some(""));
        assert_eq!(optional(None).as_str(), None);
        for field in ["host", "terminal type"] {
            assert_eq!(c(value, field).unwrap_err().code, Code::Protocol);
        }
    }
}
