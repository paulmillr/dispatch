use crate::client as engine;
use helper::ssh::{Ask, Channel, Exit, Future, Lease, Transport};
use messages::api::{SshCredential, SshKeyboardInteractiveParams, SshPasswordParams, SshPrompt, SshSignParams, SshTrustDecision, SshTrustParams, commands};
use engine::{AuthOutcome, BoxFuture, ConnectOptions, ExecEvents, Session, SessionEvents};
use std::{collections::BTreeMap, ffi::OsStr, fs::File, io, os::{fd::{AsFd, FromRawFd, OwnedFd}, unix::{ffi::OsStrExt, net::UnixStream}}, sync::{Arc, Mutex}, task::{Poll, Waker}, time::Duration};

/// ssh.open's transports with the in-process one beside OpenSSH (helper's `ssh::open`): the app's SSH engine (the
/// table it registered, `client::Engine`), with the app's connection settings (upstream `SSHConnection`). App credentials ask on the opening's link; absent, retain the
/// legacy identity and known-host files (unhashed names).
pub fn open(params: &messages::api::SshOpenParams, ask: Ask) -> io::Result<Box<dyn Transport>> {
    owned(params, ask, Arc::new(engine::Cache::default()))
}

pub(crate) fn owned(params: &messages::api::SshOpenParams, ask: Ask, keys: Arc<engine::Cache>) -> io::Result<Box<dyn Transport>> {
    let messages::api::SshTransport::Swift(variant) = &params.transport else { return helper::ssh::open(params, ask) };
    let port = variant.port.unwrap_or(22);
    let engine = engine::Engine::registered().ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "this app registered no SSH engine"))?;
    owned_with(engine, params, ask, keys, port)
}

/// An opening's credentials as its logins use them (each `connect` and `exec` logs in again): read in place, never
/// copied per login, and their key files, passphrases and seeds zeroed when the opening's transport goes, as 0.1.11's
/// app wiped a key file and passphrase once parsed. The opening's own `SshOpenParams` copies are its caller's.
struct Secrets(Vec<SshCredential>);
impl Drop for Secrets {
    fn drop(&mut self) {
        use messages::api::SshKeyMaterial as Material;
        for credential in &mut self.0 {
            let SshCredential::Material(value) = credential else { continue };
            match &mut value.key {
                Material::Openssh(key) => {
                    zero(&mut key.file);
                    // Zero bytes are valid UTF-8: the String stays a String.
                    if let Some(passphrase) = &mut key.passphrase { zero(unsafe { passphrase.as_bytes_mut() }); }
                }
                Material::Ed25519(key) => zero(&mut key.seed),
                _ => {}
            }
        }
    }
}

/// Overwrites `bytes` with zeros, in a way the optimizer keeps.
pub(crate) fn zero(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() { unsafe { std::ptr::write_volatile(byte, 0) } }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// `owned` on the given engine (a test's).
pub(crate) fn owned_with(ssh: engine::Engine, params: &messages::api::SshOpenParams, ask: Ask, keys: Arc<engine::Cache>, port: u16) -> io::Result<Box<dyn Transport>> {
    let messages::api::SshTransport::Swift(variant) = &params.transport else { return helper::ssh::open(params, ask) };
    let options = ConnectOptions { engine: ssh, host: params.destination.clone(), port, timeout: Duration::from_secs(15), keepalive_interval: Duration::from_secs(15), keepalive_max: 3 };
    if let Some(credentials) = &variant.credentials {
        struct App { ask: Ask, host: String, port: u16 }
        impl SessionEvents for App {
            fn host_key(&self, key: engine::HostKey) -> BoxFuture<bool> {
                let params = SshTrustParams { open: self.ask.parent(), host: self.host.clone(), port: self.port,
                    algorithm: key.algorithm, fingerprint: key.fingerprint, public_key: key.openssh };
                let answer = self.ask.call::<commands::SshTrust>(params.encoded());
                Box::pin(async move { matches!(answer.await, Ok(SshTrustDecision::Trust(_))) })
            }
            fn disconnected(&self, _: engine::Code, _: String) {}
        }
        let events = Arc::new(App { ask: ask.clone(), host: params.destination.clone(), port });
        let (user, credentials, client, host) = (variant.user.clone(), Arc::new(Secrets(credentials.clone())), params.client.clone(), params.destination.clone());
        let auth = Arc::new(move |session: Arc<Session>| -> Future<AuthOutcome> {
            let (ask, user, credentials, client, keys, host) = (ask.clone(), user.clone(), credentials.clone(), client.clone(), keys.clone(), host.clone());
            Box::pin(async move {
                let mut remaining = None;
                let mut partial = false;
                for credential in credentials.0.iter() {
                    let method = match credential { SshCredential::Key(_) | SshCredential::Material(_) => 2, SshCredential::Password(_) => 1, SshCredential::KeyboardInteractive(_) => 4, SshCredential::Unknown(..) => continue };
                    if remaining.is_some_and(|allowed| allowed & method == 0) { continue; }
                    let ask = ask.clone();
                    let outcome = match credential {
                        SshCredential::Key(key) => {
                            let public = ssh_key::PublicKey::from_openssh(&key.public_key).and_then(|key| key.to_bytes()).map_err(io::Error::other)?;
                            let reference = key.key.clone();
                            // The engine signs Ed25519 and ECDSA keys this way (upstream ExternalSignerKey), never RSA.
                            session.auth_signer(&user, &public, false, Box::new(move |data| {
                                let params = SshSignParams { open: ask.parent(), key: reference.clone(), data, hash: None };
                                let answer = ask.call::<commands::SshSign>(params.encoded());
                                Box::pin(async move { answer.await.ok().and_then(|result| result.signature) })
                            })).await
                        }
                        SshCredential::Material(value) => {
                            let material = keys.load(ssh, client.as_deref(), &value.key).map_err(|_| io::Error::new(io::ErrorKind::PermissionDenied, "The SSH key could not be loaded"))?;
                            let site = engine::Site { host: host.clone(), port, user: user.clone(), key: material.fingerprint() };
                            let mut refused = false;
                            // Upstream KeyLogins, the app's (key-logins.json): a key that logged in here goes direct first.
                            if ssh.direct(&site) {
                                let outcome = material.clone().authenticate(&session, &user, true).await;
                                ssh.answered(&site, engine::Login::of_direct(&outcome));
                                match outcome {
                                    AuthOutcome::Failure { remaining: methods, partial: accepted } => { remaining = Some(methods); partial = accepted; refused = true; }
                                    outcome => return Ok(outcome),
                                }
                                if remaining.is_some_and(|allowed| allowed & method == 0) { continue; }
                            }
                            let outcome = material.authenticate(&session, &user, false).await;
                            if matches!(outcome, AuthOutcome::Success) {
                                ssh.answered(&site, if refused { engine::Login::LoggedInAfterRefusal } else { engine::Login::LoggedIn });
                            }
                            outcome
                        }
                        SshCredential::Password(_) => {
                            let result = ask.call::<commands::SshPassword>(SshPasswordParams { open: ask.parent() }.encoded()).await?;
                            let password = result.password.ok_or_else(|| io::Error::new(io::ErrorKind::Interrupted, "SSH password cancelled"))?;
                            session.auth_password(&user, &password).await
                        }
                        SshCredential::KeyboardInteractive(_) => session.auth_keyboard_interactive(&user, move |name, instruction, prompts| {
                            let params = SshKeyboardInteractiveParams { open: ask.parent(), name, instruction,
                                prompts: prompts.into_iter().map(|p| SshPrompt { text: p.text, echo: p.echo }).collect() };
                            let answer = ask.call::<commands::SshKeyboardInteractive>(params.encoded());
                            Box::pin(async move { answer.await.ok().and_then(|result| result.answers) })
                        }).await,
                        SshCredential::Unknown(..) => continue,
                    };
                    match outcome {
                        AuthOutcome::Failure { remaining: methods, partial: accepted } => { remaining = Some(methods); partial = accepted; }
                        outcome => return Ok(outcome),
                    }
                }
                Ok(AuthOutcome::Failure { remaining: remaining.unwrap_or(0), partial })
            })
        });
        return Ok(Box::new(InProcess { options: Arc::new(options), events, auth }));
    }
    let identity = std::fs::read(OsStr::from_bytes(&variant.identity))?;
    let key = ssh.parse_key(&identity, None).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    let name = if port == 22 { params.destination.clone() } else { format!("[{}]:{port}", params.destination) };
    let known = String::from_utf8_lossy(&std::fs::read(OsStr::from_bytes(&variant.known))?).into_owned();
    // Each line: names (comma-separated), key type, key; the type and key are what the host must show.
    let keys = known.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        let names = words.next()?;
        names.split(',').any(|n| n == name).then(|| words.take(2).collect::<Vec<_>>().join(" "))
    });
    struct Trust(Vec<String>);
    impl SessionEvents for Trust {
        fn host_key(&self, key: engine::HostKey) -> BoxFuture<bool> {
            let shown = key.openssh.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
            let known = self.0.contains(&shown);
            Box::pin(async move { known })
        }
        fn disconnected(&self, _: engine::Code, _: String) {}
    }
    let user = variant.user.clone();
    Ok(Box::new(InProcess::new(options, Arc::new(Trust(keys.collect())), Arc::new(move |session: Arc<Session>| {
        let (user, key) = (user.clone(), key.clone());
        Box::pin(async move { session.auth_key(&user, &key, false).await })
    }))))
}

/// A channel's events; the second: its exec's own connection's end for good (`Final`), which the channel's loss then
/// is (a terminal's never is set: its connection's lease says it, `Ended`).
pub(crate) struct Events(pub(crate) helper::ssh::Events, pub(crate) Arc<Mutex<Option<String>>>);

/// An exec's connection's events (`exec`: one connection per exec): a host key that changed at a key re-exchange ends
/// it for good, which its channel's loss then is (`Events`: `Exit::Refused`, as `Ended` says it of a terminal
/// connection), so a setup step on it is final (upstream 5c2a590 SSHHostSessionDriver.establish). The engine says the
/// connection's end and the channel's in either order: a channel lost before its connection said why stays lost, as
/// upstream's (its `lossError` is read when the step failed).
pub(crate) struct Final { pub(crate) events: Arc<dyn SessionEvents>, pub(crate) ended: Arc<Mutex<Option<String>>> }
impl SessionEvents for Final {
    fn host_key(&self, key: engine::HostKey) -> BoxFuture<bool> { self.events.host_key(key) }
    fn disconnected(&self, code: engine::Code, message: String) {
        if code == engine::Code::HostKeyChanged { *self.ended.lock().unwrap() = Some(changed(&message)); }
        self.events.disconnected(code, message);
    }
}

/// How a connection that ended for a host key changed at a key re-exchange says it.
fn changed(message: &str) -> String {
    format!("The host key changed during the connection ({message}). Connect again to check it against the trusted key.")
}

pub struct InProcess {
    options: Arc<ConnectOptions>,
    events: Arc<dyn SessionEvents>,
    auth: Auth,
}

type Auth = Arc<dyn Fn(Arc<Session>) -> Future<AuthOutcome> + Send + Sync>;

/// A job or connection remains owned when the future awaiting its next stage is cancelled.
struct Guard<F: FnOnce()>(Option<F>);
impl<F: FnOnce()> Drop for Guard<F> {
    fn drop(&mut self) { if let Some(stop) = self.0.take() { stop(); } }
}

#[derive(Default)]
struct Pending { closed: bool, next: u64, waiters: BTreeMap<u64, Waker> }

#[derive(Clone, Default)]
struct Cancel(Arc<Mutex<Pending>>);
impl Cancel {
    fn close(&self) {
        let waiters = {
            let mut pending = self.0.lock().unwrap();
            pending.closed = true;
            std::mem::take(&mut pending.waiters)
        };
        for waker in waiters.into_values() { waker.wake(); }
    }

    async fn run<T>(&self, start: impl FnOnce() -> BoxFuture<T>) -> Option<T> {
        let id = {
            let mut pending = self.0.lock().unwrap();
            if pending.closed { return None; }
            let id = pending.next;
            pending.next = id.checked_add(1).expect("SSH pending decision id exhausted");
            id
        };
        let guard = {
            let pending = self.0.clone();
            Guard(Some(move || { pending.lock().unwrap().waiters.remove(&id); }))
        };
        let mut future = start();
        let result = std::future::poll_fn(|context| {
            let mut pending = self.0.lock().unwrap();
            if pending.closed { return Poll::Ready(None); }
            pending.waiters.insert(id, context.waker().clone());
            drop(pending);
            future.as_mut().poll(context).map(Some)
        }).await;
        drop(guard);
        result
    }
}

struct Questions { events: Arc<dyn SessionEvents>, cancel: Cancel }
impl SessionEvents for Questions {
    fn host_key(&self, key: engine::HostKey) -> BoxFuture<bool> {
        let (events, cancel) = (self.events.clone(), self.cancel.clone());
        Box::pin(async move { cancel.run(|| events.host_key(key)).await.unwrap_or(false) })
    }
    fn disconnected(&self, code: engine::Code, message: String) { self.events.disconnected(code, message); }
}

impl InProcess {
    pub fn new(options: ConnectOptions, events: Arc<dyn SessionEvents>, auth: Arc<dyn Fn(Arc<Session>) -> BoxFuture<AuthOutcome> + Send + Sync>) -> Self {
        Self { options: Arc::new(options), events, auth: Arc::new(move |session| {
            let answer = auth(session);
            Box::pin(async move { Ok(answer.await) })
        }) }
    }
}

/// A connection made and authenticated (`decisions` answer the app's questions while it opens), closed when its guard
/// drops.
async fn login(options: Arc<ConnectOptions>, questions: Arc<dyn SessionEvents>, decisions: &Cancel, auth: &Auth) -> io::Result<(Arc<Session>, Guard<impl FnOnce() + Send + use<>>)> {
    let options = ConnectOptions { engine: options.engine, host: options.host.clone(), port: options.port, timeout: options.timeout,
        keepalive_interval: options.keepalive_interval, keepalive_max: options.keepalive_max };
    let (host, port) = (options.host.clone(), options.port);
    // What only the user can fix (an untrusted host key, a key the engine refuses) is a refusal: ssh.open says so.
    let session = Session::connect(options, questions).await.map_err(|error| io::Error::new(failed(error.code), explain(&error, &host, port)))?;
    let connection = {
        let session = session.clone();
        Guard(Some(move || session.close()))
    };
    match decisions.run(|| auth(session.clone())).await.ok_or_else(|| io::Error::new(io::ErrorKind::Interrupted, "SSH opening cancelled"))?? {
        AuthOutcome::Success => Ok((session, connection)),
        AuthOutcome::Failure { .. } => Err(io::Error::new(io::ErrorKind::PermissionDenied, "SSH authentication refused")),
        AuthOutcome::Error(_) => Err(io::Error::other("SSH authentication failed")),
    }
}

/// How a connect that failed ends ssh.open: what only the user can fix is a refusal (PermissionDenied), which the app
/// does not retry; a cancel is the cancel; anything else (network, protocol) is a failure the app retries.
pub(crate) fn failed(code: engine::Code) -> io::ErrorKind {
    use engine::Code::*;
    match code { HostKeyRejected | HostKeyChanged | InvalidKey | WrongPassphrase | Unsupported | Incompatible => io::ErrorKind::PermissionDenied, Cancelled => io::ErrorKind::Interrupted, _ => io::ErrorKind::Other }
}

/// What a connection that failed before any SSH says, as the app said it (upstream MobileTransport's
/// SSHTransportError.describe): what failed, named with the endpoint, and what usually fixes it: Tailscale for its names
/// and addresses, Local Network access for a host on the LAN (iOS answers "no route" when it is denied).
pub(crate) fn explain(failure: &engine::Failure, host: &str, port: u16) -> String {
    use engine::Code::*;
    let ipv4 = || -> Option<[u8; 4]> { host.split('.').map(|part| part.parse().ok()).collect::<Option<Vec<u8>>>()?.try_into().ok() };
    let tailscale = host.ends_with(".ts.net") || !host.contains('.') && !host.contains(':') || ipv4().is_some_and(|a| a[0] == 100 && (64..=127).contains(&a[1]));
    let lower = host.to_lowercase();
    let local = lower.ends_with(".local") || lower.starts_with("fe80:") || lower.starts_with("fd") && lower.contains(':')
        || ipv4().is_some_and(|a| a[0] == 10 || a[0] == 192 && a[1] == 168 || a[0] == 172 && (16..=31).contains(&a[1]) || a[0] == 169 && a[1] == 254);
    match failure.code {
        HostKeyRejected => "The host key was not trusted.".into(),
        Incompatible => failure.message.clone(),
        HostKeyChanged => format!("The host key changed during the connection ({}). Connect again to check it against the trusted key.", failure.message),
        HostNotFound if tailscale => format!("Can’t find {host}. Check the name, and that Tailscale is on."),
        HostNotFound => format!("Can’t find {host}. Check the address."),
        ConnectionRefused => format!("{host} refused the connection on port {port}. Check that SSH (Remote Login on a Mac) is on and the port is right."),
        Unreachable if local => format!("Can’t reach {host} from this network. On the same Wi-Fi, allow Dispatch in Settings › Privacy & Security › Local Network."),
        Unreachable if tailscale => format!("Can’t reach {host} from this network. Check that Tailscale is on."),
        Unreachable => format!("Can’t reach {host} from this network."),
        NoAnswer if tailscale => format!("{host} didn’t answer on port {port}. Check that Tailscale is on and the host is awake."),
        NoAnswer => format!("{host} didn’t answer on port {port}. Check that it’s awake and reachable from this network."),
        _ => failure.to_string(),
    }
}

/// `job`, cancelled (with `cancel`'s pending questions) when the future awaiting it drops; a failed job withdraws them
/// too. The job runs on a thread of its own: an opening polled once still goes on to its
/// questions, whoever polls it next; dropped, the job is dropped too (its connect abandoned: the engine stops it,
/// `cancel_connect`); a job's panic is its owner's.
async fn run<T: Send + 'static>(job: impl std::future::Future<Output = io::Result<T>> + Send + 'static, cancel: Cancel) -> io::Result<T> {
    use std::sync::atomic::{AtomicBool, Ordering};
    let stop = Arc::new(AtomicBool::new(false));
    let done = engine::Slot::new();
    let (set, stopped) = (done.clone(), stop.clone());
    let mut job = Box::pin(job);
    let job = std::future::poll_fn(move |context| {
        if stopped.load(Ordering::Acquire) { return Poll::Ready(Err(io::Error::new(io::ErrorKind::Interrupted, "SSH opening cancelled"))); }
        job.as_mut().poll(context)
    });
    let thread = std::thread::Builder::new().name("dispatch-ssh-open".into())
        .spawn(move || set.set(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine::block_on(job)))))?.thread().clone();
    let mut guard = Guard(Some(move || { cancel.close(); stop.store(true, Ordering::Release); thread.unpark(); }));
    let result = done.get().await.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    if result.is_ok() { guard.0 = None; }
    result
}

/// The engine's stream of a channel as the helper's: its socket's two ends, its lease (cancelled: the socket shut).
fn channel(fd: std::os::fd::RawFd, socket: Arc<Mutex<Option<UnixStream>>>, lease: Lease, peer: Result<std::net::IpAddr, String>) -> io::Result<Channel> {
    // SAFETY: the engine transfers this fresh descriptor to its caller on success.
    let stream = UnixStream::from(unsafe { OwnedFd::from_raw_fd(fd) });
    stream.set_nonblocking(true)?;
    let input = File::from(OwnedFd::from(stream.try_clone()?));
    let output = File::from(OwnedFd::from(stream.try_clone()?));
    *socket.lock().unwrap() = Some(stream);
    Ok(Channel { input, output, lease, peer })
}

/// Tells the connection's lease that it ended (the engine says it once; a later word finds it already told).
pub(crate) struct Ended { pub(crate) events: Arc<dyn SessionEvents>, pub(crate) lease: Arc<Mutex<Option<helper::ssh::Events>>> }
impl SessionEvents for Ended {
    fn host_key(&self, key: engine::HostKey) -> BoxFuture<bool> { self.events.host_key(key) }
    fn disconnected(&self, code: engine::Code, message: String) {
        if let Some(events) = self.lease.lock().unwrap().take() {
            // A host key that changed at a key re-exchange ends the connection for good: the app says why and does not
            // reconnect on its own (upstream HostConnection: a refused loss ends its retries).
            if code == engine::Code::HostKeyChanged {
                events.stderr(changed(&message).as_bytes());
                events.finish(Exit::Refused);
            } else {
                events.stderr(message.as_bytes());
                events.finish(Exit::Lost);
            }
        }
        self.events.disconnected(code, message);
    }
}

impl Transport for InProcess {
    /// One engine connection, a PTY session channel per terminal on it (as the app's SSHConnection.shell).
    fn connect(&self) -> Future<helper::ssh::Connection> {
        let (options, events, auth) = (self.options.clone(), self.events.clone(), self.auth.clone());
        Box::pin(async move {
            let cancel = Cancel::default();
            let told = Arc::new(Mutex::new(None));
            let questions = Arc::new(Ended { events: Arc::new(Questions { events, cancel: cancel.clone() }), lease: told.clone() });
            let decisions = cancel.clone();
            let kept = Arc::new(Mutex::new(None::<Box<dyn FnOnce() + Send>>));
            let (lease, events) = {
                let (kept, told) = (kept.clone(), told.clone());
                // Let go: the connection closes, which the engine says (above); before it was kept, nothing to close.
                Lease::new(move || match kept.lock().unwrap().take() {
                    Some(close) => close(),
                    None => if let Some(events) = told.lock().unwrap().take() { events.finish(Exit::Cancelled) },
                }, || Ok(()))?
            };
            *told.lock().unwrap() = Some(events);
            let session = run(async move {
                let (session, mut connection) = login(options, questions, &decisions, &auth).await?;
                *kept.lock().unwrap() = Some(Box::new(connection.0.take().expect("a connection's guard closes it")));
                Ok(session)
            }, cancel).await?;
            let peer = session.peer().map(|peer| peer.ip()).ok_or_else(|| "the connection has no peer address".to_string());
            let open = move |term: &str, cols: u16, rows: u16, command: Option<String>| -> Future<helper::ssh::Shell> {
                let (session, term, peer) = (session.clone(), term.to_string(), peer.clone());
                Box::pin(run(async move {
                    let socket = Arc::new(Mutex::new(None::<UnixStream>));
                    let (lease, events) = {
                        let socket = socket.clone();
                        Lease::new(move || if let Some(socket) = socket.lock().unwrap().take() { let _ = socket.shutdown(std::net::Shutdown::Both); }, || Ok(()))?
                    };
                    let (fd, shell) = engine::terminal(&session, &term, cols.into(), rows.into(), command.as_deref(), Arc::new(Events(events, Arc::default()))).await
                        .map_err(|error| io::Error::other(error.to_string()))?;
                    let resizer = engine::Resizer::new();
                    resizer.attach(shell);
                    let resize = Box::new(move |cols: u16, rows: u16| { resizer.resize(cols.into(), rows.into()); Ok(()) });
                    Ok(helper::ssh::Shell { channel: channel(fd, socket, lease, peer)?, resize })
                }, Cancel::default()))
            };
            Ok(helper::ssh::Connection { lease, open: Box::new(open) })
        })
    }

    fn exec(&self, command: String) -> Future<Channel> {
        let (options, events, auth) = (self.options.clone(), self.events.clone(), self.auth.clone());
        Box::pin(async move {
            let cancel = Cancel::default();
            let ended = Arc::new(Mutex::new(None));
            let questions = Arc::new(Final { events: Arc::new(Questions { events, cancel: cancel.clone() }), ended: ended.clone() });
            let decisions = cancel.clone();
            run(async move {
                let (session, connection) = login(options, questions, &decisions, &auth).await?;
                // Cancellation may happen before exec returns its socket. Its callback still owns completion.
                let socket = Arc::new(Mutex::new(None::<UnixStream>));
                let (lease, events) = {
                    let socket = socket.clone();
                    let eof = socket.clone();
                    Lease::new(move || {
                        decisions.close();
                        if let Some(socket) = socket.lock().unwrap().take() { let _ = socket.shutdown(std::net::Shutdown::Both); }
                        drop(connection);
                    }, move || {
                        let socket = eof.lock().unwrap();
                        interop::sys::eof(socket.as_ref().ok_or_else(|| io::Error::from(io::ErrorKind::NotConnected))?.as_fd())
                    })?
                };
                let fd = engine::exec(&session, &command, Arc::new(Events(events, ended))).await.map_err(|error| io::Error::other(error.to_string()))?;
                channel(fd, socket, lease, session.peer().map(|peer| peer.ip()).ok_or_else(|| "the connection has no peer address".to_string()))
            }, cancel).await
        })
    }
}

impl ExecEvents for Events {
    fn stderr(&self, bytes: &[u8]) { self.0.stderr(bytes); }
    fn exited(&self, exit: engine::Exit) {
        self.0.finish(match exit {
            engine::Exit::Status(code) => Exit::Status(code),
            engine::Exit::Signal(signal) => Exit::Signal(signal),
            engine::Exit::Lost => match self.1.lock().unwrap().clone() {
                Some(said) => { self.0.stderr(said.as_bytes()); Exit::Refused }
                None => Exit::Lost,
            },
            // A refused exec request (upstream 00bcfa5 hands the socket over before the reply): nothing ran. Not the
            // helper's `Exit::Refused` (a channel lost for good, a changed host key): the message goes to stderr, as
            // the refusal's error did before, and the channel is lost.
            engine::Exit::Refused(message) => {
                self.0.stderr(message.as_bytes());
                Exit::Lost
            }
        });
    }
}
