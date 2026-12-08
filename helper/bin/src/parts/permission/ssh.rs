//! SSH integration consent and identity preflight, independent of the selected UDP or SSH carrier.
use crate::{relay::Remote, ssh::{Ask, Provider, Stop}, surface::Link};
use messages::api::{self, Call, Envelope, EnvelopeCall, Outcome, PermissionGrant, PermissionRequest, SshDestination, SshHost, SshOpenParams, SshTransport, commands};
use std::io;

/// SSHLaunch's consent lookup budget; presentation-only configuration reads retain their shorter budget.
pub(crate) const LOOKUP: u64 = 10_000;

/// OpenSSH keeps the first option value; wrapper consent and rechecks must use the same forwarding view.
pub(crate) fn configuration_options(command: &mut std::process::Command,
    options: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>>) {
    command.args(["-G", "-o", "ClearAllForwardings=no"]).args(options);
}

/// The complete resolved connection configuration. The wrapper supplies its original scope before private master
/// flags are added; in-process SSH has its complete resolved transport object instead of an ssh -G process.
pub(crate) fn scope(params: &SshOpenParams, stop: &Stop, provider: &Provider) -> io::Result<SshDestination> {
    scope_in(params, stop, provider, &Default::default(), None)
}

fn scope_in(params: &SshOpenParams, stop: &Stop, provider: &Provider,
            environment: &std::collections::BTreeMap<String, String>, directory: Option<&std::path::Path>) -> io::Result<SshDestination> {
    if let Some(scope) = &params.scope
        && !matches!(params.transport, SshTransport::Swift(_)) { return Ok(scope.clone()) }
    match &params.transport {
        SshTransport::Swift(transport) => {
            let executable = std::env::current_exe()?.to_string_lossy().into_owned();
            // Consent binds the actual public key, never private encoding, passphrase or hardware reference.
            let mut public = transport.clone();
            if let Some(credentials) = &mut public.credentials {
                for credential in credentials {
                    let source = match credential {
                        api::SshCredential::Material(value) => api::SshKeySource::Material(api::SshKeySourceMaterial { key: value.key.clone() }),
                        api::SshCredential::Key(value) => api::SshKeySource::PublicLine(api::SshKeySourcePublicLine { line: value.public_key.clone() }),
                        _ => continue,
                    };
                    let info = (provider.inspect)(&api::SshKeyParams { source, comment: Some(String::new()) })?;
                    *credential = api::SshCredential::Key(api::SshCredentialKey { key: String::new(), public_key: info.public_line });
                }
            }
            let mut bytes = Vec::new();
            messages::wire::Put::put(&SshTransport::Swift(public), &mut bytes);
            let fingerprint = messages::sha256::hash(&bytes).iter().map(|b| format!("{b:02x}")).collect();
            let actual = SshDestination { executable, destination: params.destination.clone(), account: Some(transport.user.clone()), configuration_fingerprint: Some(fingerprint), options: Vec::new() };
            if let Some(scope) = &params.scope {
                let expected = SshDestination { executable: actual.executable.clone(), ..scope.clone() };
                if expected != actual || std::fs::canonicalize(&scope.executable)? != std::fs::canonicalize(&actual.executable)? {
                    return Err(io::Error::new(io::ErrorKind::PermissionDenied, "The SSH executable or configuration changed during consent"));
                }
                return Ok(scope.clone());
            }
            Ok(actual)
        }
        #[cfg(feature = "local")]
        SshTransport::Openssh(transport) => {
            let prefix = if transport.command.is_empty() { vec!["ssh".into()] } else { transport.command.clone() };
            let executable = std::path::PathBuf::from(&prefix[0]);
            let executable = if executable.is_absolute() { executable } else {
                std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).map(|p| p.join(&executable)).find(|p| p.is_file()).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "SSH executable not found"))?
            };
            let scope = SshDestination { executable: executable.to_string_lossy().into_owned(), destination: params.destination.clone(), ..Default::default() };
            let mut command = std::process::Command::new(executable);
            configuration_options(&mut command, &prefix[1..]);
            command.args(["--", &params.destination]);
            command.envs(environment);
            if let Some(directory) = directory { command.current_dir(directory); }
            let start = std::time::Instant::now();
            let mut query = crate::ssh::Configuration::start(command, scope, 0).ok_or_else(|| io::Error::other("SSH configuration did not resolve"))?;
            query.deadline = LOOKUP;
            for _ in 0.. {
                if query.step(crate::io::ms(start)).is_some() {
                    return query.consent().ok_or_else(|| io::Error::other("SSH configuration did not resolve a consent scope"));
                }
                stop.wait(&query.fds(), Some(query.deadline.saturating_sub(crate::io::ms(start))))?;
            }
            unreachable!("configuration wait ended")
        }
        _ => Err(io::Error::new(io::ErrorKind::Unsupported, "SSH transport cannot resolve a consent scope")),
    }
}

/// Recheck a configuration this process can resolve. A wrapper checks its original arguments itself, before passing
/// its scope with private master flags; in-process SSH's resolved transport object is immutable.
pub(crate) fn recheck(params: &SshOpenParams, stop: &Stop, provider: &Provider) -> io::Result<()> {
    recheck_in(params, stop, provider, &Default::default(), None)
}

thread_local! {
    /// The ssh invocation this helper's own wrapper runs (`wrapping`), on the thread that opens it.
    static WRAPPED: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
}

/// `work` (an opening: `start`) with `invocation` as what this helper's own wrapper (`/bin/sh -c 'exec …'`: the
/// launcher's, cli.rs; a Reconnect's, parts/ssh/replace.rs) runs: the ssh its command stands for, whose consent its
/// owner checked against the login's own words. A mark in this process, on this thread, for the opening's duration:
/// nothing the app sends sets it, so a command the app sent is always held to its scope as it is.
pub(crate) fn wrapping<T>(invocation: Vec<String>, work: impl FnOnce() -> T) -> T {
    struct Restore(Option<Vec<String>>);
    impl Drop for Restore { fn drop(&mut self) { let previous = self.0.take(); WRAPPED.with(|wrapped| *wrapped.borrow_mut() = previous); } }
    let _restore = Restore(WRAPPED.with(|wrapped| wrapped.borrow_mut().replace(invocation)));
    work()
}

/// A reconnect's consent check runs in the same verified launcher context as its new master and channels.
pub(crate) fn recheck_in(params: &SshOpenParams, stop: &Stop, provider: &Provider,
                         environment: &std::collections::BTreeMap<String, String>, directory: Option<&std::path::Path>) -> io::Result<()> {
    if matches!(params.transport, SshTransport::Swift(_)) && params.scope.is_some() {
        scope(params, stop, provider)?;
    }
    if let (Some(expected), SshTransport::Openssh(transport)) = (&params.scope, &params.transport) {
        // This helper's own wrapper (`wrapping`): the ssh it runs is the scope's own file; the rest of its consent its
        // owner compared, against the words the wrapper carries (cli.rs `resolve`; parts/ssh.rs `checked`'s `check`).
        if let Some(invocation) = WRAPPED.with(|wrapped| wrapped.borrow().clone()) { return same_file(expected, &invocation) }
        // Any other command (the app's) is an `ssh` and the scope's own, before anything of it runs (its `ssh -G`
        // included), and resolves to the scope.
        same_executable(expected, &transport.command)?;
        let mut current = params.clone();
        current.scope = None;
        if &scope_in(&current, stop, provider, environment, directory)? != expected { return Err(io::Error::other("The SSH account or configuration changed during authentication")) }
    }
    Ok(())
}

/// A given scope covers only the executable it names: the command's must be an `ssh` and that same file, checked
/// before anything of the command runs (its `ssh -G` included), so an app value never picks what runs here.
fn same_executable(scope: &SshDestination, command: &[String]) -> io::Result<()> {
    let program = std::path::PathBuf::from(command.first().map_or("ssh", String::as_str));
    if program.file_name().is_none_or(|name| name != "ssh") { return Err(refused()) }
    same_file(scope, command)
}

fn refused() -> io::Error { io::Error::new(io::ErrorKind::PermissionDenied, "The SSH command is not the one consent was given for") }

/// The program `command` runs is the scope's executable, the same file (whatever its name: a launcher's prefix may
/// name another program, `DISPATCH_SSH_EXECUTABLE`).
fn same_file(scope: &SshDestination, command: &[String]) -> io::Result<()> {
    let refused = refused;
    let program = std::path::PathBuf::from(command.first().map_or("ssh", String::as_str));
    let program = if program.is_absolute() { program } else {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).map(|p| p.join(&program)).find(|p| p.is_file()).ok_or_else(refused)?
    };
    match (std::fs::canonicalize(&program), std::fs::canonicalize(&scope.executable)) {
        (Ok(program), Ok(expected)) if program == expected => Ok(()),
        _ => Err(refused()),
    }
}

/// A remembered/user choice only, never the absence of one. None cancels; an empty choice is ordinary SSH.
pub(crate) fn choose(params: &mut SshOpenParams, ask: &Ask, stop: &Stop, provider: &Provider) -> io::Result<Vec<String>> {
    if matches!(params.transport, SshTransport::Swift(_)) && params.scope.is_some() {
        scope(params, stop, provider)?;
    }
    let choice = match &params.permission {
        Some(choice) => choice.clone(),
        None => {
            let scope = scope(params, stop, provider)?;
            let request = PermissionRequest { scope: scope.clone(), parent: ask.parent() };
            let choice = stop.run(ask.call::<commands::PermissionAsk>(request.encoded()))?;
            // Resolve again after the shared prompt, before any installation.
            if self::scope(params, stop, provider)? != scope { return Err(io::Error::other("The SSH account or configuration changed during consent")) }
            params.scope = Some(scope);
            params.permission = Some(choice.clone());
            choice
        }
    };
    choice.capabilities.ok_or_else(|| io::Error::new(io::ErrorKind::Interrupted, "cancelled"))
}

/// Validate the reported account before granting any integration (SSHBootstrap's old validate, without field limits).
pub(crate) fn identity(host: &SshHost) -> bool {
    let (Some(identity), Some(account)) = (&host.identity, &host.account) else { return false };
    [&identity.host, &identity.boot, &account.home].into_iter().all(|s| !s.is_empty() && !s.chars().any(char::is_control)) && account.home.starts_with('/')
}

/// Empty-grant preflight (ssh.host), then permission.set acknowledged before a route or UDP is exposed. This owns the
/// Remote throughout: framing, pacing and buffered messages are never reset between preflight and normal traffic.
pub(crate) const GRANT: u64 = crate::relay::HOST - 2;

pub(crate) struct Preflight {
    grant: PermissionGrant,
    host: Option<SshHost>,
}

impl Preflight {
    pub fn new(capabilities: Vec<String>) -> Self {
        Self { grant: PermissionGrant { capabilities: capabilities.into_iter().collect::<std::collections::BTreeSet<_>>().into_iter().collect() }, host: None }
    }

    pub fn heard(&mut self, result: api::EnvelopeResult, remote: &mut Remote, now: u64) -> io::Result<Option<SshHost>> {
        if result.call == crate::relay::HOST {
            let value = match result.outcome { Outcome::Ok(bytes) => commands::SshHost::read_result(&bytes), _ => None };
            let Some(value) = value.filter(identity) else { return Err(io::Error::other("Invalid SSH helper identity")) };
            self.host = Some(value);
            remote.send(now, vec![Envelope::Call(EnvelopeCall { route: 0, call: GRANT, part: commands::PermissionSet::PART, command: commands::PermissionSet::ID, params: self.grant.encoded() })])?;
        } else if result.call == GRANT {
            let value = match result.outcome { Outcome::Ok(bytes) => commands::PermissionSet::read_result(&bytes), _ => None };
            if self.host.is_none() || value.as_ref() != Some(&self.grant) { return Err(io::Error::other("the helper did not apply its permission grant")) }
            return Ok(self.host.take());
        }
        Ok(None)
    }
}

/// The preflight on `remote`, given up at `by` (a setup's greeting: what is left of its deadline, bootstrap.rs `start`).
pub(crate) fn authorize(remote: &mut Remote, capabilities: Vec<String>, stop: &Stop, by: std::time::Instant) -> io::Result<SshHost> {
    let start = std::time::Instant::now();
    // Rounded up: a wait past `limit` (whole ms) is past `by`, as a start given the same deadline sees it.
    let limit = by.saturating_duration_since(start).as_micros().div_ceil(1000) as u64;
    remote.ask(0)?;
    let mut preflight = Preflight::new(capabilities);
    for _ in 0.. {
        let now = crate::io::ms(start);
        let ready = stop.wait_on(&remote.descriptors().into_iter().map(|(fd,r,w)|Ok((fd.host()?,r,w))).collect::<io::Result<Vec<_>>>()?, Some(remote.deadline(now).unwrap_or(limit).min(limit).saturating_sub(now)))?;
        let now = crate::io::ms(start);
        if now >= limit { return Err(io::Error::new(io::ErrorKind::TimedOut, crate::bootstrap::late(0, limit))) }
        let got = remote.receive(now, &ready)?.ok_or(io::ErrorKind::UnexpectedEof)?;
        for envelope in got {
            let Envelope::Result(result) = envelope else { continue };
            if let Some(host) = preflight.heard(result, remote, now)? { return Ok(host) }
        }
        remote.send(now, Vec::new())?;
    }
    unreachable!("permission preflight wait ended")
}

/// What an opening opened: the host's helper started (its channel, what the start took, its grant, when its greeting is
/// given up: its setup's deadline), or the connection only, nothing started on the host: with ordinary consent, or (its
/// why) because no helper starts there.
pub(crate) enum Host { Helper(crate::ssh::Channel, u64, Vec<String>, std::time::Instant), Ordinary(crate::ssh::Connection, Option<String>) }

/// `by`: a second start's setup deadline, the first's (bootstrap.rs `start`).
pub(crate) fn start(params: &SshOpenParams, ask: Ask, provider: Provider, env: &[(&str, &str)], stop: &Stop, by: Option<std::time::Instant>, mode: Option<&str>) -> io::Result<Host> {
    let mut params = params.clone();
    let approved = params.permission.is_some();
    // A scope the caller gave (choose resolves none then) is compared with the command before the command first runs,
    // when the login is to carry a helper (an ordinary one runs as the caller's own ssh): an `ssh` must be the scope's
    // and resolve to it (`recheck`). This helper's own wrapper (the launcher's and replace.rs's `/bin/sh -c`, marked by
    // `wrapping`) is held to the ssh it runs, its owner having checked its own command (parts/ssh.rs `checked`).
    let supplied = params.scope.is_some() && matches!(params.transport, SshTransport::Openssh(_));
    let capabilities = if params.plain { Vec::new() } else { choose(&mut params, &ask, stop, &provider)? };
    if supplied && !capabilities.is_empty() { recheck(&params, stop, &provider)?; }
    let transport = (provider.open)(&params, ask.clone())?;
    if capabilities.is_empty() { return Ok(Host::Ordinary(stop.run(transport.connect())?, None)) }
    // A launcher authenticated its master before consent. A direct opening authenticates without installing
    // integrations, then consults the same scope again, as the upstream consent flow did.
    let capabilities = if approved { capabilities } else {
        let (_, state) = crate::bootstrap::run(&*transport, ":", &[], stop)?;
        if state.exit != Some(crate::ssh::Exit::Status(0)) { return Err(io::Error::other("the host refused commands")) }
        params.permission = None;
        choose(&mut params, &ask, stop, &provider)?
    };
    if capabilities.is_empty() { return Ok(Host::Ordinary(stop.run(transport.connect())?, None)) }
    recheck(&params, stop, &provider)?;
    let command=match mode{None=>"local",Some("login")=>"login",Some(_)=>return Err(io::ErrorKind::InvalidInput.into())};
    match crate::bootstrap::start(&*transport, &params, command, env, stop, &provider, by)? {
        Ok((channel, took, by)) => Ok(Host::Helper(channel, took, capabilities, by)),
        Err(why) => Ok(Host::Ordinary(stop.run(transport.connect())?, Some(why.to_string()))),
    }
}

#[cfg(all(test, feature = "local"))]
mod tests {
    use super::*;
    use messages::api::PermissionDecision;
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

    /// A consented scope for `/usr/bin/ssh` with `options`, as the wrapper resolves it, and an open that only records it ran.
    fn consented(options: &[&str]) -> (SshOpenParams, Provider, Arc<AtomicBool>) {
        let output = std::process::Command::new("/usr/bin/ssh").args(["-G", "-o", "ClearAllForwardings=no"]).args(options).arg("fixture").output().unwrap();
        assert!(output.status.success(), "SSH configuration query failed: {:?}", output.stderr);
        let scope = SshDestination { executable: "/usr/bin/ssh".into(), destination: "fixture".into(), ..Default::default() };
        let scope = crate::parts::permission::consent(&scope, &String::from_utf8(output.stdout).unwrap()).unwrap();
        let mut params = SshOpenParams { destination: "fixture".into(), scope: Some(scope), transport: SshTransport::Openssh(Default::default()),
            permission: Some(PermissionDecision { capabilities: Some(vec!["stats.sample".into()]) }), ..Default::default() };
        if let SshTransport::Openssh(transport) = &mut params.transport {
            transport.command = std::iter::once("/usr/bin/ssh").chain(options.iter().copied()).map(String::from).collect();
        }
        let opened = Arc::new(AtomicBool::new(false));
        let flag = opened.clone();
        let provider = Provider { open: Arc::new(move |_, _| { flag.store(true, Ordering::SeqCst); Err(io::Error::other("not opened in tests")) }), ..Provider::default() };
        (params, provider, opened)
    }

    fn command(params: &mut SshOpenParams) -> &mut Vec<String> {
        let SshTransport::Openssh(transport) = &mut params.transport else { unreachable!() };
        &mut transport.command
    }

    #[test]
    fn a_command_other_than_its_scope_never_runs() {
        let options = ["-F", "/dev/null", "-o", "User=fixture"];
        let (params, provider, opened) = consented(&options);
        // The command consented to reaches its transport.
        assert_eq!(start(&params, Ask::default(), provider.clone(), &[], &Stop::default(), None, None).err().map(|e| e.to_string()), Some("not opened in tests".into()));
        assert!(opened.swap(false, Ordering::SeqCst));
        // Options the scope does not cover (a host's ProxyCommand) are refused before the first spawn.
        let mut changed = params.clone();
        command(&mut changed).extend(["-o".into(), "ProxyCommand=/usr/bin/false".into()]);
        assert!(start(&changed, Ask::default(), provider.clone(), &[], &Stop::default(), None, None).is_err());
        assert!(!opened.load(Ordering::SeqCst), "the transport opened a command its scope does not cover");
    }

    /// A command the app sent with a scope runs only as the scope's own `ssh`: one through another program (a
    /// `/bin/sh -c` as the helper's wrappers use, which the app could send too) is refused before anything of it runs.
    /// The helper's own wrapper is told apart by a mark in this process (`wrapping`), held to the ssh it runs.
    #[test]
    fn an_apps_command_through_another_program_is_refused_and_only_the_helpers_own_wrapper_passes() {
        let (params, provider, opened) = consented(&["-F", "/dev/null"]);
        let folder = std::env::temp_dir().join(format!("dispatch-wrapped-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let marker = folder.join("ran");
        let mut wrapped = params.clone();
        *command(&mut wrapped) = ["/bin/sh", "-c", &format!("touch '{}'; exec \"$0\" \"$@\"", marker.display()), "/usr/bin/ssh", "-F", "/dev/null"].map(String::from).to_vec();
        // As the app sent it: refused, nothing of it ran, the transport never opened.
        assert_eq!(recheck(&wrapped, &Stop::default(), &provider).expect_err("an app's wrapper").kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(start(&wrapped, Ask::default(), provider.clone(), &[], &Stop::default(), None, None).err().map(|e| e.kind()), Some(io::ErrorKind::PermissionDenied));
        assert!(!marker.exists() && !opened.load(Ordering::SeqCst), "an app's command through another program ran");
        // Marked as this helper's own, running the scope's ssh: it opens.
        let own = wrapping(vec!["/usr/bin/ssh".into()], || start(&wrapped, Ask::default(), provider.clone(), &[], &Stop::default(), None, None));
        assert_eq!(own.err().map(|e| e.to_string()), Some("not opened in tests".into()));
        assert!(opened.swap(false, Ordering::SeqCst));
        // Marked, but running another program than its scope's: refused.
        let other = folder.join("ssh");
        std::fs::write(&other, "#!/bin/sh\nexit 1\n").unwrap();
        let refused = wrapping(vec![other.display().to_string()], || start(&wrapped, Ask::default(), provider.clone(), &[], &Stop::default(), None, None));
        assert_eq!(refused.err().map(|e| e.kind()), Some(io::ErrorKind::PermissionDenied));
        assert!(!opened.load(Ordering::SeqCst));
        // The mark is the opening's only: after it, the same command is the app's again.
        assert_eq!(recheck(&wrapped, &Stop::default(), &provider).expect_err("unmarked again").kind(), io::ErrorKind::PermissionDenied);
        // Another thread never sees it.
        wrapping(vec!["/usr/bin/ssh".into()], || {
            let elsewhere = std::thread::scope(|scope| scope.spawn(|| recheck(&wrapped, &Stop::default(), &provider).map_err(|e| e.kind())).join().unwrap());
            assert_eq!(elsewhere, Err(io::ErrorKind::PermissionDenied));
        });
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_scope_refuses_an_ssh_that_is_not_its_own() {
        let (params, provider, opened) = consented(&["-F", "/dev/null"]);
        let folder = std::env::temp_dir().join(format!("dispatch-scope-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let marker = folder.join("ran");
        let other = folder.join("ssh");
        std::fs::write(&other, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
        std::fs::set_permissions(&other, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        // An `ssh` that is not the scope's never runs, not even for its `ssh -G`: refused before anything of it does.
        let mut changed = params.clone();
        command(&mut changed)[0] = other.display().to_string();
        assert_eq!(recheck(&changed, &Stop::default(), &provider).expect_err("another ssh").kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(start(&changed, Ask::default(), provider.clone(), &[], &Stop::default(), None, None).err().map(|e| e.kind()),
                   Some(io::ErrorKind::PermissionDenied));
        assert!(!marker.exists(), "an executable the scope does not name ran");
        assert!(!opened.load(Ordering::SeqCst));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
