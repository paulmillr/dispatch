use super::*;
use crate::{io::nonblocking, reactor::Reactor};
use std::{net::{IpAddr, ToSocketAddrs}, os::{fd::OwnedFd, unix::process::ExitStatusExt}, process::{Child, Command, ExitStatus, Stdio}, time::{Duration, Instant}};

pub struct OpenSsh { command: Vec<String>, login: Option<Vec<String>>, host: String, grace: Duration, environment: std::collections::BTreeMap<String, String>, directory: Option<std::path::PathBuf> }

struct Owned(Child);
impl Drop for Owned {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) { let _ = self.0.kill(); }
        let _ = self.0.wait();
    }
}

impl OpenSsh {
    pub fn new(command: Vec<String>, host: String, grace: Duration) -> io::Result<Self> {
        if command.first().is_none_or(|s| s.is_empty()) || host.is_empty() || Instant::now().checked_add(grace).is_none() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid OpenSSH command, destination or close grace"));
        }
        Ok(Self { command, login: None, host, grace, environment: Default::default(), directory: None })
    }

    pub(crate) fn environment(mut self, environment: std::collections::BTreeMap<String, String>) -> Self {
        self.environment = environment;
        self
    }

    /// Resolve UDP against the original login, while the channel's private-master flags stay unchanged.
    pub(crate) fn login(mut self, login: Option<Vec<String>>) -> Self {
        self.login = login;
        self
    }

    pub(crate) fn directory(mut self, directory: Option<std::path::PathBuf>) -> Self {
        self.directory = directory;
        self
    }
}

/// A shell's requested agent belongs to its own SSH session, never the helper channel. Keep both pipe ends and the
/// lease until the native terminal ends, so sshd's forwarded socket stays live while the PTY's data uses UDP.
pub(crate) fn forwarded_agent(command: Vec<String>, host: String, stop: &Stop) -> io::Result<Option<(Channel, String)>> {
    let transport = OpenSsh::new(command, host, GRACE)?;
    let mut channel = stop.run(transport.exec("printf 'DISPATCH_AGENT_SOCKET=%s\\n' \"${SSH_AUTH_SOCK:-}\"; exec cat >/dev/null".into()))?;
    let started = Instant::now();
    let (mut pending, mut bytes) = (Vec::new(), 0);
    for _ in 0.. {
        let mut buffer = [0; 4096];
        match channel.input.read(&mut buffer) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "forwarded agent session ended before naming its socket")),
            Ok(count) => {
                bytes += count;
                if bytes > 65_536 { return Err(io::Error::new(io::ErrorKind::InvalidData, "forwarded agent session output exceeds its bound")); }
                pending.extend_from_slice(&buffer[..count]);
                while let Some(end) = pending.iter().position(|b| *b == b'\n') {
                    let line: Vec<_> = pending.drain(..=end).collect();
                    if let Some(path) = line[..end].strip_prefix(b"DISPATCH_AGENT_SOCKET=") {
                        if path.len() > 4096 { return Err(io::Error::new(io::ErrorKind::InvalidData, "forwarded agent socket path exceeds its bound")); }
                        let path = String::from_utf8(path.to_vec()).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
                        return Ok((!path.is_empty()).then_some((channel, path)))
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                let left = Duration::from_secs(10).saturating_sub(started.elapsed());
                if left.is_zero() { return Err(io::Error::new(io::ErrorKind::TimedOut, "forwarded agent session did not name its socket")); }
                if channel.lease.state()?.exit.is_some() { return Err(io::ErrorKind::UnexpectedEof.into()); }
                stop.wait_on(&[(channel.input.as_raw_fd(), true, false), (channel.lease.fd(), true, false)], Some(left.as_millis() as u64))?;
            }
            Err(error) => return Err(error),
        }
    }
    unreachable!("forwarded agent socket read ended")
}

impl OpenSsh {
    fn peer_query(&self) -> Command {
        peer_command(self.login.as_deref().unwrap_or(&self.command), &self.host, &self.environment, self.directory.as_deref())
    }

    fn exec_channel(&self, command: String, locate: bool) -> Future<Channel> {
        let query = locate.then(|| self.peer_query());
        let (prefix, host, grace, environment, directory) = (self.command.clone(), self.host.clone(), self.grace, self.environment.clone(), self.directory.clone());
        Box::pin(async move {
            let peer = if let Some(query) = query { query_peer(query).await } else { Err(NO_PEER.into()) };
            let command = "exec /bin/sh -c ".to_string() + &crate::bootstrap::quote(&command);
            let mut child = Command::new(&prefix[0]);
            child.args(&prefix[1..]).args(["-T", "--", &host, &command]).envs(environment)
                .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
            if let Some(directory) = directory { child.current_dir(directory); }
            let mut owned = Owned(child.spawn()?);
            let input = File::from(OwnedFd::from(owned.0.stdout.take().expect("OpenSSH stdout was piped")));
            let output = File::from(OwnedFd::from(owned.0.stdin.take().expect("OpenSSH stdin was piped")));
            let stderr = owned.0.stderr.take().expect("OpenSSH stderr was piped");
            for fd in [input.as_raw_fd(), output.as_raw_fd()] { nonblocking(fd)?; }
            Ok(Channel { input, output, lease: watch(owned, Some(stderr), grace)?, peer })
        })
    }

}

impl Transport for OpenSsh {
    fn exec(&self, command: String) -> Future<Channel> { self.exec_channel(command, true) }
    fn exec_setup(&self, command: String) -> Future<Channel> { self.exec_channel(command, false) }
    fn locate_helper(&self, mut channel: Channel) -> Future<Channel> {
        let query = self.peer_query();
        Box::pin(async move {
            channel.peer = query_peer(query).await;
            Ok(channel)
        })
    }

    /// Nothing is kept between terminals: each is `ssh -tt` on a PTY of this side's, as a person's terminal runs ssh
    /// (its questions, a password, on that terminal; its size forwarded by ssh). The connection ends when dropped.
    fn connect(&self) -> Future<Connection> {
        let (prefix, host, grace, environment, directory) = (self.command.clone(), self.host.clone(), self.grace, self.environment.clone(), self.directory.clone());
        Box::pin(async move {
            // Nothing to end but what is open on it: the lease ends when it is let go.
            let slot = Arc::new(Mutex::new(None::<Events>));
            let (lease, events) = { let slot = slot.clone(); Lease::new(move || if let Some(events) = slot.lock().unwrap().take() { events.finish(Exit::Cancelled) }, || Ok(()))? };
            *slot.lock().unwrap() = Some(events);
            let open = move |term: &str, cols: u16, rows: u16, command: Option<String>| -> Future<Shell> {
                let (prefix, host, term, environment, directory) = (prefix.clone(), host.clone(), term.to_string(), environment.clone(), directory.clone());
                Box::pin(async move {
                    let (master, path) = interop::sys::pty()?;
                    let side = interop::sys::terminal(&path)?;
                    interop::sys::resize(side.as_raw_fd(), cols, rows)?;
                    let mut ssh = Command::new(&prefix[0]);
                    ssh.args(&prefix[1..]).args(["-tt", "--", &host]).args(command).envs(environment).env("TERM", term)
                        .stdin(side.try_clone()?).stdout(side.try_clone()?).stderr(side);
                    if let Some(directory) = directory { ssh.current_dir(directory); }
                    let owned = Owned(interop::sys::controlled(&mut ssh).spawn()?);
                    drop(ssh);
                    let (input, output) = (File::from(master.try_clone()?), File::from(master));
                    nonblocking(input.as_raw_fd())?;
                    let control = File::from(output.try_clone()?);
                    let resize = Box::new(move |cols, rows| interop::sys::resize(control.as_raw_fd(), cols, rows));
                    Ok(Shell { channel: Channel { input, output, lease: watch(owned, None, grace)?, peer: Err("a terminal's ssh is no host link".into()) }, resize })
                })
            };
            Ok(Connection { lease, open: Box::new(open) })
        })
    }
}

/// The lease of an OpenSSH process: its end (reaped first) and its standard error, if it has its own; cancelled, it is
/// told to end (SIGTERM), then killed after `grace`.
fn watch(mut owned: Owned, stderr: Option<std::process::ChildStderr>, grace: Duration) -> io::Result<Lease> {
            let mut reactor = Reactor::new()?;
            let mut stderr = stderr.map(|stderr| -> io::Result<_> { nonblocking(stderr.as_raw_fd())?; Ok(stderr) }).transpose()?;
            let exit = reactor.child(owned.0.id())?;
            let (control, mut cancel) = UnixStream::pair()?;
            cancel.set_nonblocking(true)?;
            reactor.interest(cancel.as_raw_fd(), true, false)?;
            if let Some(stderr) = &stderr { reactor.interest(stderr.as_raw_fd(), true, false)?; }
            let (lease, events) = Lease::new(move || drop(control), || Ok(()))?;
            std::thread::Builder::new().name("ssh-process".into()).spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let result = (|| -> io::Result<Exit> {
                        let mut deadline = None;
                        for _ in 0.. {
                            let ready = match deadline {
                                Some(at) => reactor.until(at)?, None => Some(reactor.wait()?),
                            };
                            let Some(ready) = ready else {
                                if let Err(error) = owned.0.kill() {
                                    if owned.0.try_wait()?.is_none() { return Err(error); }
                                }
                                let status = owned.0.wait()?;
                                if let Some(stderr) = &mut stderr { drain(stderr, &events, true)?; }
                                return Ok(status_exit(status));
                            };
                            if exit.matches(ready) {
                                let status = owned.0.wait()?;
                                if let Some(stderr) = &mut stderr { drain(stderr, &events, true)?; }
                                return Ok(status_exit(status));
                            }
                            if ready.fd == cancel.as_raw_fd() {
                                let mut byte = [0];
                                match cancel.read(&mut byte) {
                                    Ok(count) => assert_eq!(count, 0, "SSH cancellation socket carried unexpected data"),
                                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                                    Err(error) => return Err(error),
                                }
                                reactor.interest(cancel.as_raw_fd(), false, false)?;
                                signal(owned.0.id(), 15)?;
                                #[cfg(target_os = "linux")] signal(owned.0.id(), 18)?;
                                #[cfg(target_vendor = "apple")] signal(owned.0.id(), 19)?;
                                deadline = Some(Instant::now().checked_add(grace).expect("validated SSH close grace overflowed"));
                            } else if let Some(stderr) = stderr.as_mut().filter(|s| ready.fd == s.as_raw_fd()) && !drain(stderr, &events, false)? {
                                reactor.interest(stderr.as_raw_fd(), false, false)?;
                            }
                        }
                        unreachable!("OpenSSH monitor loop ended")
                    })();
                    // Reap before publishing completion, including an external monitor failure.
                    drop(owned);
                    match result {
                        Ok(exit) => events.finish(exit),
                        Err(error) => { events.stderr(error.to_string().as_bytes()); events.finish(Exit::Lost); }
                    }
                }));
                if result.is_err() { std::process::abort(); }
            })?;
            Ok(lease)
}

/// The address `ssh` with `prefix`'s options connects to for `host` (`ssh -G`: its HostName, Port and AddressFamily),
/// else why none (`address`). Only the HostName ssh uses is resolved, never the typed alias.
pub fn peer(prefix: &[String], host: &str) -> Result<IpAddr, String> {
    let output = peer_command(prefix, host, &Default::default(), None).output().map_err(|_| NO_PEER.to_string())?;
    if !output.status.success() { return Err(NO_PEER.into()); }
    resolve_peer(&output.stdout)
}

const NO_PEER: &str = "ssh -G does not say where it connects";

fn peer_command(prefix: &[String], host: &str, environment: &std::collections::BTreeMap<String, String>, directory: Option<&std::path::Path>) -> Command {
    let prefix = login(prefix);
    let mut command = Command::new(&prefix[0]);
    command.args(&prefix[1..]).args(["-G", "--", host]).envs(environment).stdin(Stdio::null()).stderr(Stdio::null());
    if let Some(directory) = directory { command.current_dir(directory); }
    command
}

fn resolve_peer(bytes: &[u8]) -> Result<IpAddr, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| NO_PEER.to_string())?;
    address(text, |name, port| Ok((name, port).to_socket_addrs()?.map(|address| address.ip()).collect()))
}

/// The opening only awaits the result. Dropping it wakes the collector, which owns and reaps the query's group.
async fn query_peer(command: Command) -> Result<IpAddr, String> {
    struct Cancel(crate::collect::Stop);
    impl Drop for Cancel { fn drop(&mut self) { self.0.cancel(); } }
    type State = (Option<Result<IpAddr, String>>, Option<Waker>);
    let cancel = Cancel(crate::collect::Stop::new(Default::default(), "ssh/config".into()).map_err(|_| NO_PEER.to_string())?);
    let state = Arc::new(Mutex::new(State::default()));
    let (worker, stop) = (state.clone(), cancel.0.clone());
    std::thread::Builder::new().name("ssh-config".into()).spawn(move || {
        let answer = match crate::collect::cancellable(command, None, 1_048_576, 0, &stop) {
            Ok(output) if output.status.success() && !output.truncated => resolve_peer(&output.stdout),
            _ => Err(NO_PEER.into()),
        };
        let waker = { let mut state = worker.lock().unwrap(); state.0 = Some(answer); state.1.take() };
        if let Some(waker) = waker { waker.wake(); }
    }).map_err(|_| NO_PEER.to_string())?;
    std::future::poll_fn(|context| {
        let mut state = state.lock().unwrap();
        if let Some(answer) = state.0.take() { Poll::Ready(answer) }
        else { state.1 = Some(context.waker().clone()); Poll::Pending }
    }).await
}

/// `prefix` as the login runs it: a command over its master ends in the riding block (`riding`), whose `-F /dev/null`
/// would hide the login's own configuration from `ssh -G` (an alias would come back as its own HostName).
fn login(prefix: &[String]) -> &[String] {
    prefix.windows(4).rposition(|words| words[0] == "-F" && words[1] == "/dev/null" && words[2] == "-S")
        .filter(|&at| prefix[at..].iter().map(String::as_str).eq(riding(&prefix[at + 3])))
        .map_or(prefix, |at| &prefix[..at])
}

/// Where `ssh -G`'s `text` says ssh connects: an address HostName as it is (no lookup), a name through `resolve`, in
/// ssh's AddressFamily; else why none: `relay::MULTIHOP` through a ProxyJump or ProxyCommand (only that reaches the
/// host), or that ssh does not say or the host has no address of its AddressFamily.
fn address(text: &str, resolve: impl FnOnce(&str, u16) -> io::Result<Vec<IpAddr>>) -> Result<IpAddr, String> {
    let unknown = || "ssh -G does not say where it connects".to_string();
    let value = |key| text.lines().find_map(|line| login::setting(line, key)).filter(|value| *value != "none");
    // ProxyCommand=/usr/bin/false is upstream's master reuse (docs/security.md): no second connection, not a hop.
    if value("proxyjump").is_some() || value("proxycommand").is_some_and(|command| command != "/usr/bin/false") { return Err(crate::relay::MULTIHOP.into()); }
    let (name, family) = (value("hostname").ok_or_else(unknown)?, value("addressfamily"));
    let port = value("port").and_then(|port| port.parse::<u16>().ok()).ok_or_else(unknown)?;
    let addresses = match name.parse::<IpAddr>() { Ok(ip) => vec![ip], Err(_) => resolve(name, port).map_err(|error| format!("{name}: {error}"))? };
    addresses.into_iter().find(|ip| match family { Some("inet") => ip.is_ipv4(), Some("inet6") => ip.is_ipv6(), _ => true })
        .ok_or_else(|| format!("{name} has no address of ssh's AddressFamily"))
}

fn drain(stderr: &mut impl Read, events: &Events, all: bool) -> io::Result<bool> {
    let mut bytes = [0; 65_536];
    for _ in 0.. {
        match stderr.read(&mut bytes) {
            Ok(0) => return Ok(false),
            Ok(count) => events.stderr(&bytes[..count]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(true),
            Err(e) => return Err(e),
        }
        if !all || events.state.lock().unwrap().state.stderr.len() == 65_536 { return Ok(true); }
    }
    unreachable!("SSH diagnostic drain loop ended")
}

fn status_exit(status: ExitStatus) -> Exit {
    match (status.code(), status.signal()) {
        (Some(255), _) => Exit::Lost,
        (Some(code), _) => Exit::Status(u32::try_from(code).expect("negative OpenSSH exit status")),
        (_, Some(signal)) => Exit::Signal(signal.to_string()),
        _ => unreachable!("OpenSSH status has neither an exit code nor a signal"),
    }
}

#[cfg(test)]
#[path = "openssh.test.rs"]
mod tests;
