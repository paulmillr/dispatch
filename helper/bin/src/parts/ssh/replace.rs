//! A retained UDP login's Reconnect, done by its local: as upstream 2dc162c9's app did it with its own master while
//! the launcher waited, the launcher need not run for it (SSHReconnectIntegration ...DuringReplacementShellStartup
//! SIGSTOPs it). The login's own command authenticates its master in an authentication terminal of this helper (as the
//! launcher's replacement had it: cli.rs `login`); the opening over that master is this side's (`Ssh::start`), its
//! route said as the launcher's pane's, no shell yet. Once the launcher answered the detaches it owes it is asked to
//! take the route over (spec "Server over server": a UDP session is reconnected to with its key): its udp.open through
//! its Door goes to the route's host once what was called on the route is answered (a fresh epoch of the same server
//! drops the older one's undelivered datagrams; what the app sends meanwhile waits: the reverse of the route a login
//! left, `Handover`), its answer goes back, and its Door carries the route from then on; it starts its shell.
use super::*;

/// A retained login's Reconnect this side does: the app's ssh.open (`call`, `params`), its master's control path in a
/// directory of this process (open: the path names it by this fd, short as ssh's socket path must be; a replay has the
/// recorded path and no directory), the opening's route once authenticated, whether the launcher was asked to take it
/// over, its udp.open for that.
pub(super) struct Replacing {
    call: u64,
    params: SshOpenParams,
    master: String,
    held: Option<(std::path::PathBuf, std::sync::Arc<std::fs::File>)>,
    route: Option<u64>,
    asked: bool,
    take: Option<api::EnvelopeCall>,
    /// The master ended (`ssh -O exit`: the route is on UDP, its channel let go).
    exited: bool,
    /// How its authentication terminal ended, as its view (this side's own, `FIRST`) said: until the pane retired.
    status: Option<Option<i32>>,
    /// What it had printed when it ended (`printed`), read once, before its pane goes.
    said: Option<Vec<String>>,
    /// The original consent and the exact -f -N master resolve before an authentication terminal is made.
    check: Option<Configuration>,
    /// Selected from the verified original launcher, never the local helper's replacement values.
    environment: BTreeMap<String, String>,
    forward_agent: bool,
    directory: Option<std::path::PathBuf>,
    /// How its authentication terminal's ssh asks (0.1.9 c4b785bfd: in the strip, never on a terminal).
    askpass: Askpass,
}

/// The Reconnect's ssh asks through this helper: SSH_ASKPASS (forced) is `dispatch-helper askpass` (cli.rs), which
/// brings its prompt over a socket beside the master's; each goes to the app as ssh.keyboard_interactive of the
/// Reconnect's ssh.open (its `name` ssh's SSH_ASKPASS_PROMPT hint, one prompt), and the answer, or none, back to it.
/// One asks at a time, as ssh does. A replay has no socket: what was asked comes from its tape.
#[derive(Default)]
struct Askpass {
    listener: Option<std::os::unix::net::UnixListener>,
    asker: Option<(std::os::unix::net::UnixStream, Vec<u8>)>,
    /// The app's call for the question asked.
    call: Option<u64>,
}

impl Askpass {
    /// Its program and socket, beside the master (whose path is short as a socket's must be), and the terminal's
    /// environment that makes ssh ask through them.
    fn environment(master: &str) -> [(String, String); 3] {
        let beside = |name: &str| std::path::Path::new(master).with_file_name(name).to_string_lossy().into_owned();
        [("SSH_ASKPASS".into(), beside("askpass")), ("SSH_ASKPASS_REQUIRE".into(), "force".into()), ("DISPATCH_ASKPASS".into(), beside("askpass.sock"))]
    }

    /// Made in the master's own directory (none in a replay).
    fn open(directory: Option<&std::path::Path>) -> io::Result<Self> {
        let mut askpass = Self::default();
        let Some(directory) = directory else { return Ok(askpass) };
        use std::os::unix::fs::PermissionsExt;
        let program = directory.join("askpass");
        let helper = std::env::current_exe()?;
        std::fs::write(&program, format!("#!/bin/sh\nexec {} askpass \"$@\"\n", crate::bootstrap::quote(&helper.to_string_lossy())))?;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700))?;
        let listener = std::os::unix::net::UnixListener::bind(directory.join("askpass.sock"))?;
        listener.set_nonblocking(true)?;
        askpass.listener = Some(listener);
        Ok(askpass)
    }

    /// A whole question (its asker shut its side) goes to the app. Only from the asker `verified` admits (`root`: the
    /// authentication terminal's process, `ssh`: the login's ssh executable); another connection is closed unheard.
    fn step(&mut self, tape: &crate::tape::Tape, section: &str, open: u64, root: Option<u32>, ssh: &str, out: &mut Out) -> io::Result<()> {
        use std::io::Read;
        if self.call.is_some() { return Ok(()) }
        let (listener, asker) = (&self.listener, &mut self.asker);
        let asked = tape.ready(section, "asked", || {
            if asker.is_none() && let Ok((stream, _)) = listener.as_ref()?.accept() {
                if !verified(&stream, root, ssh) { return None }
                if let Err(error) = stream.set_nonblocking(true) { return Some((Vec::new(), Err(error))) }
                *asker = Some((stream, Vec::new()));
            }
            let (stream, read) = asker.as_mut()?;
            let mut buffer = [0u8; 4096];
            loop {
                match stream.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(n) => read.extend_from_slice(&buffer[..n]),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => return None,
                    Err(error) => return Some((Vec::new(), Err(error))),
                }
            }
            Some((Vec::new(), Ok(crate::value::bytes(read).encoded())))
        })?;
        let Some((_, asked)) = asked else { return Ok(()) };
        let asked = crate::value::read(&asked?)?;
        let text = String::from_utf8_lossy(crate::value::view(&asked).bytes().ok_or(io::ErrorKind::InvalidData)?).into_owned();
        let (hint, prompt) = text.split_once('\0').unwrap_or(("", &text));
        let params = api::SshKeyboardInteractiveParams { open, name: hint.into(), instruction: String::new(),
            prompts: vec![api::SshPrompt { text: prompt.into(), echo: false }] };
        self.call = Some(out.call(0, commands::SshKeyboardInteractive::PART, commands::SshKeyboardInteractive::ID, params.encoded()));
        Ok(())
    }

    /// The app's answer to its question goes to the asker; false: not its call. Only whether there was one is recorded.
    fn answer(&mut self, tape: &crate::tape::Tape, section: &str, result: &EnvelopeResult) -> bool {
        use std::io::Write;
        if self.call != Some(result.call) { return false }
        self.call = None;
        let value = match &result.outcome {
            Outcome::Ok(bytes) => commands::SshKeyboardInteractive::read_result(bytes).and_then(|r| r.answers).and_then(|a| a.into_iter().next()),
            _ => None,
        };
        let asker = self.asker.take();
        let _ = tape.call(section, "answered", crate::value::boolean(value.is_some()).encoded(), || {
            if let Some((mut stream, _)) = asker {
                stream.set_nonblocking(false)?;
                let mut reply = vec![if value.is_some() { b'1' } else { b'0' }];
                if let Some(value) = &value { reply.extend_from_slice(value.as_bytes()); }
                stream.write_all(&reply)?;
            }
            Ok(crate::value::null().encoded())
        });
        true
    }

    /// Its terminal ended: a question still asked is withdrawn.
    fn end(&mut self, out: &mut Out) {
        self.asker = None;
        if let Some(call) = self.call.take() { out.envelope(&Envelope::Cancel(api::EnvelopeCancel { route: 0, call })); }
    }
}

/// Whether the process on the other end of an askpass connection is this Reconnect's own asker (docs/security.md,
/// reconnect askpass; the Mac's SSHAskpass `hasValidRequester`): this account's, running this helper's executable (the
/// askpass program execs it), and a direct child of an ssh, the login's executable (`ssh`: by path when it is one, else
/// by name), that runs in the authentication terminal (`root` its process). A ProxyCommand's or another process that
/// learned the socket's path is not; it is closed unanswered.
pub(super) fn verified(stream: &std::os::unix::net::UnixStream, root: Option<u32>, ssh: &str) -> bool {
    use std::os::fd::AsRawFd;
    (|| -> io::Result<bool> {
        let peer = crate::process::credentials(stream.as_raw_fd())?;
        let (asker, root) = (crate::process::raw(peer.pid)?, crate::process::raw(root.ok_or(io::ErrorKind::NotFound)?)?);
        let parent = crate::process::raw(asker.parent)?;
        let own = std::env::current_exe()?.canonicalize()?;
        let canonical = |path: &str| std::fs::canonicalize(path).ok();
        let expected = std::path::Path::new(ssh);
        let from_ssh = if expected.is_absolute() { canonical(&parent.process.executable).is_some_and(|path| Some(path) == canonical(ssh)) }
            else { std::path::Path::new(&parent.process.executable).file_name() == expected.file_name() };
        let account = crate::process::uid();
        Ok(peer.uid == account && asker.uid == account && parent.uid == account && root.uid == account && from_ssh
            && canonical(&asker.process.executable).as_deref() == Some(own.as_path())
            && crate::process::descendant(&parent.process, &root.process)?
            && crate::process::raw(peer.pid)?.same(&asker) && crate::process::raw(parent.process.pid)?.same(&parent))
    })().unwrap_or(false)
}

/// The retained route an opening replaces until its launcher takes it over, and where that udp.open is.
pub(super) struct Replaced { route: u64, take: Take }
enum Take { No, Waiting(api::EnvelopeCall), Asked(u64), Took(EnvelopeResult) }

/// The relay's own call that asks the route's host for its launcher's udp.open (not the app's, nor UDP's own `OWN`).
const TAKE: u64 = RETAIN - 1;

/// How the authentication terminal ended, if its view said so in `reply` (its state gone, with the status).
pub(super) fn ended(reply: &Out) -> Option<Option<i32>> {
    reply.envelopes.iter().find_map(|e| match e {
        Envelope::Notify(n) => match Notify::read(n.part, n.notify, &n.data) {
            Some(Notify::Pty(notify::Pty::State(state))) if state.object == crate::view::FIRST && state.state.is_none() => Some(state.status),
            _ => None,
        },
        _ => None,
    })
}

/// The lines a terminal shows, each joined where it wrapped, the blank ones left out.
fn printed(term: &term::Term) -> Vec<String> {
    let snapshot = term.snapshot();
    let mut lines = vec![String::new()];
    for row in snapshot.buffers[usize::from(snapshot.frame.display.alt)].iter() {
        let line = lines.last_mut().expect("starts with one");
        line.extend(row.line.cells.iter().filter(|cell| cell.wide != term::Wide::Tail)
            .map(|cell| if cell.text == 0 { " ".into() } else { row.line.text(*cell) }));
        if !row.line.wrapped { lines.push(String::new()); }
    }
    lines.iter().map(|line| line.trim().to_string()).filter(|line| !line.is_empty()).collect()
}

/// Why the authentication terminal's command (`command`) failed, as ssh.open says it ("code: message"), from what it
/// printed. Its check runs only after the login's ssh succeeded, so the check's own error means a login that left no
/// connection to use: its control socket is missing (the background ssh ended, or never listened) or does not answer.
/// The line ssh printed before that (a forward whose port is taken, a proxy that closed) usually says why. Any other
/// failure is the login's, in ssh's last line and class (`crate::ssh::failure`).
fn failed(status: Option<i32>, said: &[String], destination: &str) -> String {
    let Some((last, before)) = said.split_last() else { return format!("refused: {}", crate::ssh::exited(status)) };
    if !last.starts_with("Control socket connect(") { return crate::ssh::failure(said.join("\n").as_bytes(), destination).to_string() }
    let reason = if last.ends_with("No such file or directory") { "ssh's background connection ended or never opened its control socket" }
        else { "its control socket did not answer" };
    let quote = before.last().map(|line| match line.char_indices().nth(200) {
        Some((at, _)) => format!("; ssh said “{}…”", &line[..at]),
        None => format!("; ssh said “{line}”"),
    }).unwrap_or_default();
    format!("unreachable: SSH logged in, but its connection did not become ready: {reason}{quote}.")
}

/// What the authentication terminal runs: the login's command with its master's options (it goes on in the background
/// once authenticated), then the master asked whether it runs; its status is the authentication's.
fn arguments(words: &[String], master: &str, destination: &str) -> Vec<String> {
    words.iter().cloned().chain(["-oControlMaster=yes", "-oControlPersist=yes", "-S", master, "-N", "-f", destination].map(String::from)).collect()
}

/// A Reconnect's authentication terminal: its login's command, in `directory`, with its session and askpass environment
/// as the terminal's own environment (native.rs `create`), never in the command's arguments.
fn authentication(words: &[String], master: &str, destination: &str, directory: Option<&std::path::Path>, environment: &BTreeMap<String, String>) -> api::MuxCreateParams {
    api::MuxCreateParams { parent: 0, directory: directory.map(|path| path.as_os_str().as_encoded_bytes().to_vec()), command: Some(command(words, master, destination)),
        environment: Some(environment.iter().map(|(name, value)| format!("{name}={value}")).collect()), wait: true, detached: true, ..Default::default() }
}

fn command(words: &[String], master: &str, destination: &str) -> String {
    let quote = |words: &[String]| words.iter().map(|word| crate::bootstrap::quote(word)).collect::<Vec<_>>().join(" ");
    let check = [words[0].clone(), "-F".into(), "/dev/null".into(), "-S".into(), master.into(), "-O".into(), "check".into(), destination.into()];
    let script = format!("{}\nstatus=$?\nif [ \"$status\" -ne 0 ]; then exit \"$status\"; fi\n{}", quote(&arguments(words, master, destination)), quote(&check));
    format!("/bin/sh -c {}", crate::bootstrap::quote(&script))
}

/// Upstream verifyReconnect at the current owner: two ssh-G probes, neither connecting. The part already polls a
/// reconnect every 50 ms. Configuration is nonblocking and bounded; tape.ready replays the observations without ssh.
struct Configuration {
    tape: crate::tape::Tape,
    section: String,
    job: Option<crate::ssh::Configuration>,
    expected: api::SshDestination,
    actual: Vec<String>,
    approved: Option<String>,
    kind: crate::ssh::LoginKind,
    launcher: Option<api::SshProcess>,
    environment: BTreeMap<String, String>,
    forward_agent: bool,
    directory: Option<std::path::PathBuf>,
}

impl Configuration {
    fn new(tape: crate::tape::Tape, section: String, expected: api::SshDestination, typed: Vec<String>,
           actual: Vec<String>, kind: crate::ssh::LoginKind, now: u64, launcher: Option<api::SshProcess>) -> io::Result<Self> {
        let directory = if let Some(process) = &launcher {
            use std::os::unix::ffi::{OsStrExt, OsStringExt};
            let bytes = tape.call(&section, "directory", process.encoded(), || {
                Ok(match crate::process::directory(process).ok().filter(|path| path.is_dir()) {
                    Some(path) => crate::value::bytes(path.as_os_str().as_bytes()), None => crate::value::null(),
                }.encoded())
            })?;
            let owned = crate::value::read(&bytes)?;
            let value = crate::value::view(&owned);
            if value.is_null() { None } else { Some(std::path::PathBuf::from(std::ffi::OsString::from_vec(value.bytes().ok_or(io::ErrorKind::InvalidData)?.to_vec()))) }
        } else { None };
        let mut check = Self { tape, section, job: None, expected, actual, approved: None, kind, launcher, environment: Default::default(), forward_agent: false, directory };
        check.start(&typed, now)?;
        Ok(check)
    }

    fn phase(&self) -> String { format!("{}/{}", self.section, if self.approved.is_some() { "master" } else { "typed" }) }

    fn start(&mut self, words: &[String], now: u64) -> io::Result<()> {
        let params = crate::value::list(words.iter().map(|word| crate::value::text(word)).collect()).encoded();
        let mut job = None;
        let result = self.tape.call(&self.phase(), "configure", params, || {
            let mut command = std::process::Command::new(&words[0]);
            command.args(["-G", "-o", "ClearAllForwardings=no"]).args(&words[1..]);
            command.envs(&self.environment);
            if let Some(directory) = &self.directory { command.current_dir(directory); }
            job = crate::ssh::Configuration::start(command, Default::default(), now);
            if let Some(job) = &mut job { job.deadline = now.saturating_add(super::super::permission::ssh::LOOKUP); }
            Ok(crate::value::boolean(job.is_some()).encoded())
        })?;
        let result = crate::value::read(&result)?;
        if crate::value::view(&result).boolean() != Some(true) {
            return Err(io::Error::other("The SSH configuration could not be read for the reconnect. Open a new connection."))
        }
        self.job = job;
        Ok(())
    }

    fn step(&mut self, now: u64) -> io::Result<Option<()>> {
        let result = self.tape.ready(&self.phase(), "configured", || self.job.as_mut()?.read(now).map(|bytes|
            (Vec::new(), Ok(bytes.as_ref().map_or_else(crate::value::null, |bytes| crate::value::bytes(bytes)).encoded()))))?;
        let Some((_, result)) = result else { return Ok(None) };
        self.job = None;
        let result = crate::value::read(&result?)?;
        let Some(bytes) = crate::value::view(&result).bytes() else {
            return Err(io::Error::other("The SSH configuration could not be read for the reconnect. Open a new connection."))
        };
        let text = String::from_utf8_lossy(bytes);
        if let Some(approved) = &self.approved {
            if let Some(reason) = self.kind.refusal(approved, Some(&text)) {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied,
                    format!("Dispatch cannot reconnect this connection: {reason}. Open a new connection.")))
            }
            return Ok(Some(()))
        }
        if super::super::permission::consent(&self.expected, &text).as_ref() != Some(&self.expected) {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied,
                "The SSH account or configuration changed. Open a new connection for the changed identity."))
        }
        self.forward_agent = crate::ssh::forwards_agent(&text);
        if let Some(launcher) = &self.launcher {
            let value = self.tape.call(&self.phase(), "environment", launcher.encoded(), || {
                let values = crate::ssh::session_environment_of(launcher, &text)?;
                Ok(crate::value::map(values.iter().map(|(name, value)| (name.as_str(), crate::value::text(value))).collect()).encoded())
            })?;
            let owned = crate::value::read(&value)?;
            let values = crate::value::view(&owned);
            self.environment = values.fields().ok_or(io::ErrorKind::InvalidData)?.map(|(name, value)|
                Ok((name.to_string(), value.string().ok_or(io::ErrorKind::InvalidData)?.to_string()))).collect::<io::Result<_>>()?;
        }
        self.approved = Some(text.into_owned());
        self.start(&self.actual.clone(), now)?;
        Ok(None)
    }
}

impl Opened {
    /// The launcher's udp.open through its Door: for the route's host while its Reconnect is this side's, refused when
    /// none is (one that ended meanwhile); none: not that.
    pub(super) fn taking(&mut self, call: &api::EnvelopeCall) -> Option<Vec<Envelope>> {
        if (call.part, call.command) != (commands::UdpOpen::PART, commands::UdpOpen::ID) { return None }
        let retained = self.retained.as_mut()?;
        let Some(replacing) = retained.replacing.as_mut().filter(|r| r.asked) else {
            return Some(vec![Envelope::Result(EnvelopeResult { route: 0, call: call.call, outcome: Outcome::Error("no route waits to be taken over".into()) })])
        };
        replacing.take = Some(call.clone());
        Some(Vec::new())
    }

    /// Its launcher's udp.open goes to the host now (what the route waited for is answered): as the relay's `TAKE`.
    /// False: no takeover waits here.
    pub(super) fn hand(&mut self, now: u64) -> bool {
        let Some(replaced) = self.replaced.as_mut() else { return false };
        if !matches!(replaced.take, Take::Waiting(_)) { return true }
        let Take::Waiting(call) = std::mem::replace(&mut replaced.take, Take::No) else { unreachable!("matched") };
        let mut params = api::UdpOpenParams::decode(&call.params).unwrap_or_default();
        params.client = self.client.clone();
        replaced.take = Take::Asked(call.call);
        let ask = Envelope::Call(api::EnvelopeCall { route: 0, call: TAKE, part: call.part, command: call.command, params: params.encoded() });
        if let Err(error) = self.remote.send(now, vec![ask]) { self.failed.get_or_insert(error.to_string()); }
        true
    }

    /// The host answered the launcher's udp.open: kept for it, under its own number.
    pub(super) fn took(&mut self, result: &EnvelopeResult) -> bool {
        let Some(replaced) = self.replaced.as_mut().filter(|_| result.call == TAKE) else { return false };
        if let Take::Asked(theirs) = replaced.take { replaced.take = Take::Took(EnvelopeResult { call: theirs, ..result.clone() }); }
        true
    }
}

impl Ssh {
    /// The app's Reconnect of retained UDP login `route` (its ssh.open `call`): its authentication terminal starts.
    pub(super) fn replace(&mut self, route: u64, call: u64, params: SshOpenParams, now: u64, out: &mut Out) {
        let Some((helper, client)) = self.local.clone() else { out.error(0, call, "local authentication is unavailable"); return };
        let host = self.hosts.get_mut(&route).expect("a retained login");
        let (Some(pane), Some(retained)) = (host.pane.as_ref(), host.retained.as_mut()) else { out.error(0, call, "the retained SSH owner changed"); return };
        if !pane.verified(&self.panes.borrow()) { out.error(0, call, "the retained SSH owner changed"); return }
        if retained.replacing.is_some() { out.error(0, call, "the retained SSH login is reconnecting"); return }
        retained.master = None;
        // Its own command, as the launcher would run it: the person's, or automatic reconnect's (BatchMode).
        let api::SshTransport::Openssh(transport) = &params.transport else { out.error(0, call, "the retained SSH command changed"); return };
        let typed: Vec<String> = std::iter::once(pane.scope.executable.clone()).chain(pane.scope.options.iter().cloned()).collect();
        let automatic: Vec<String> = typed.iter().take(1).cloned().chain(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"].map(String::from)).chain(typed.iter().skip(1).cloned()).collect();
        if typed[0].is_empty() || (transport.command != typed && transport.command != automatic) { out.error(0, call, "the retained SSH command changed"); return }
        if !params.permission.as_ref().and_then(|p| p.capabilities.as_ref()).is_some_and(|c| c.iter().any(|c| c == api::permission_capability_names::SHELL_LIFECYCLE)) {
            out.error(0, call, "the retained SSH owner or consent changed"); return
        }
        // The master's path names this process's directory: the capture keeps it, as every command that names it does.
        let mut held = None;
        let master = self.tape.call(&format!("ssh/reconnect.{call}/directory"), "open", Vec::new(), || {
            use std::os::unix::fs::DirBuilderExt;
            let path = crate::host::run().join(format!("replace-{call}"));
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&path)?;
            let opened = std::fs::File::open(&path)?;
            let master = if cfg!(target_os = "linux") { format!("/proc/{}/fd/{}/master", std::process::id(), opened.as_raw_fd()) }
                else { path.join("master").to_string_lossy().into_owned() };
            held = Some((path, std::sync::Arc::new(opened)));
            Ok(crate::value::text(&master).encoded())
        }).and_then(|bytes| crate::value::read(&bytes)).and_then(|value| crate::value::view(&value).string().map(str::to_owned).ok_or_else(|| io::ErrorKind::InvalidData.into()));
        let remove = |held: &Option<(std::path::PathBuf, std::sync::Arc<std::fs::File>)>| if let Some((path, _)) = held { let _ = std::fs::remove_dir_all(path); };
        let master = match master { Ok(master) => master, Err(error) => { remove(&held); out.error(0, call, error.to_string()); return } };
        let Some(expected) = params.scope.clone() else { out.error(0, call, "the retained SSH consent changed"); remove(&held); return };
        let kind = if transport.command == automatic { crate::ssh::LoginKind::SilentReconnect } else { crate::ssh::LoginKind::Reconnect };
        let actual = arguments(&transport.command, &master, &params.destination);
        let typed = typed.into_iter().chain(["--".into(), params.destination.clone()]).collect();
        let check = match Configuration::new(self.tape.clone(), format!("ssh/reconnect.{call}/configuration"), expected, typed, actual, kind, now, pane.launcher.clone()) {
            Ok(check) => check,
            Err(error) => { out.error(0, call, refusal(&error)); remove(&held); return }
        };
        let askpass = match Askpass::open(held.as_ref().map(|(path, _)| path.as_path())) {
            Ok(askpass) => askpass,
            Err(error) => { out.error(0, call, error.to_string()); remove(&held); return }
        };
        let auth = Auth { pty: super::super::pty::Pty::new(helper.clone(), client.clone()), helper, client, pane: None, closing: None, lease: None, failure: None, ended: None };
        retained.auth = Some(auth);
        retained.replacing = Some(Replacing { call, params, master, held, route: None, asked: false, take: None, exited: false, status: None, said: None, check: Some(check), environment: Default::default(), forward_agent: false, directory: None, askpass });
    }

    /// Whether a Reconnect here authenticates (its terminal's end is looked for each pass).
    pub(super) fn authenticating(&self) -> bool {
        self.hosts.values().any(|h| h.retained.as_ref().is_some_and(|r| r.replacing.as_ref().is_some_and(|r| r.route.is_none())))
    }

    /// One pass of each Reconnect this side does: authenticated, its opening starts; opened, its route is the pane's
    /// and, on UDP, its master goes; once the launcher owes no detach it is asked to take the route over; its udp.open
    /// waits for the route (`Handover`), then goes to the host; the answer goes back and its Door carries the route.
    pub(super) fn replacing(&mut self, now: u64, out: &mut Out) {
        let tape = self.tape.clone();
        let routes: Vec<u64> = self.hosts.iter().filter(|(_, h)| h.retained.as_ref().is_some_and(|r| r.replacing.is_some())).map(|(r, _)| *r).collect();
        for route in routes {
            let over = self.hosts.get(&route).and_then(|h| h.retained.as_ref()?.replacing.as_ref()?.route)
                .is_some_and(|r| !self.hosts.contains_key(&r) && !self.opening.contains_key(&r));
            let host = self.hosts.get_mut(&route).expect("listed above");
            let retained = host.retained.as_mut().expect("listed above");
            let replacing = retained.replacing.as_mut().expect("listed above");
            let Some(replacement) = replacing.route else {
                let auth = retained.auth.as_mut().expect("a Reconnect here authenticates");
                if let Some(check) = &mut replacing.check {
                    match check.step(now) {
                        Ok(None) => continue,
                        Ok(Some(())) => { replacing.environment = std::mem::take(&mut check.environment); replacing.forward_agent = check.forward_agent; replacing.directory = check.directory.clone(); replacing.check = None; }
                        Err(error) => {
                            out.error(0, replacing.call, refusal(&error));
                            retained.auth = None; retained.replacing = None;
                            continue
                        }
                    }
                    let api::SshTransport::Openssh(transport) = &replacing.params.transport else { unreachable!("checked when it began") };
                    // Its ssh asks through this helper (`Askpass`), never on the terminal.
                    let mut environment = replacing.environment.clone();
                    environment.extend(Askpass::environment(&replacing.master));
                    let create = authentication(&transport.command, &replacing.master, &replacing.params.destination, replacing.directory.as_deref(), &environment);
                    let created = match auth.create(create, replacing.call, out) {
                        Ok(created) => created,
                        Err(why) => {
                            out.error(0, replacing.call, why.or_else(|| auth.failure.take()).unwrap_or_default());
                            retained.auth = None; retained.replacing = None;
                            continue
                        }
                    };
                    // This side's view, as the launcher's was: the program starts only after the configuration checks.
                    let mut reply = Out::default();
                    auth.pty.call(0, commands::PtyOpen::ID, &api::PtyOpenParams { object: crate::view::FIRST, pane: created.pane, grid: None, above: None }.encoded(), now, &mut reply);
                    auth.ended = ended(&reply);
                    replacing.status = auth.ended;
                }
                let Some(pane) = auth.pane else { continue };
                let root = auth.helper.native().borrow().panes.get(&pane).and_then(|pane| pane.pid());
                let api::SshTransport::Openssh(transport) = &replacing.params.transport else { unreachable!("checked when it began") };
                if let Err(error) = replacing.askpass.step(&tape, &format!("ssh/reconnect.{}/askpass", replacing.call), replacing.call, root, &transport.command[0], out) {
                    auth.failure.get_or_insert(error.to_string());
                }
                if replacing.status.is_none() {
                    let mut reply = Out::default();
                    if let Err(error) = auth.pass(now, &mut reply) { auth.failure.get_or_insert(error.to_string()); }
                    replacing.status = auth.ended.or(auth.failure.as_ref().map(|_| None));
                }
                let Some(status) = replacing.status else { continue };
                replacing.askpass.end(out);
                auth.pty.end(now);
                // What it printed goes with its pane.
                if replacing.said.is_none() {
                    replacing.said = Some(auth.helper.native().borrow().panes.get(&pane).map_or_else(Vec::new, |pane| printed(&pane.term)));
                }
                let retired = auth.helper.native().borrow_mut().retire(pane, None);
                match retired { Ok(true) => {} Ok(false) => continue, Err(error) => { auth.failure.get_or_insert(error.to_string()); } }
                auth.close();
                out.notify(0, &Notify::Ssh(notify::Ssh::Authentication(api::SshAuthentication { open: replacing.call, terminal: None })));
                let own = auth.failure.take().map(|why| refusal(&io::Error::new(io::ErrorKind::PermissionDenied, why)));
                retained.auth = None;
                let replacing = retained.replacing.as_mut().expect("listed above");
                let said = replacing.said.take().unwrap_or_default();
                let failure = own.or_else(|| (status != Some(0)).then(|| failed(status, &said, &replacing.params.destination)));
                if let Some(why) = failure {
                    out.error(0, replacing.call, why);
                    retained.replacing = None;
                    continue
                }
                // Its opening rides the master, as the launcher's did (ProxyCommand=false only forbids another connection),
                // through the same kind of wrapper (/bin/sh): what is checked against the consent is the login's own
                // command, before it starts (Ssh::checked), never the private master's, which no consent names.
                let mut params = replacing.params.clone();
                let api::SshTransport::Openssh(transport) = &params.transport else { unreachable!("checked when it began") };
                let flags = crate::ssh::channel_arguments(&replacing.master, &replacing.environment);
                let command = ["/bin/sh", "-c", "exec \"$0\" \"$@\""].map(String::from).into_iter().chain(std::iter::once(transport.command[0].clone())).chain(flags).collect();
                params.transport = api::SshTransport::Openssh(api::SshTransportOpenssh { command });
                (params.launcher, params.pipe) = (None, Some(false));
                replacing.route = Some(self.next);
                let (call, own) = (replacing.call, replacing.params.clone());
                let environment = replacing.environment.clone();
                let directory = replacing.directory.clone();
                if let Err(error) = self.checked(call, params, Try::First, Some(own), Some(environment), directory) {
                    out.error(0, call, error.to_string());
                    if let Some(retained) = self.hosts.get_mut(&route).and_then(|h| h.retained.as_mut()) { retained.replacing = None; }
                }
                continue
            };
            // Its opening ended (the app was answered why), or its route did: this Reconnect is over; a launcher asked to
            // take it over is told (its answer is owed).
            if over {
                if let Some(replacing) = retained.replacing.take() {
                    if replacing.asked {
                        retained.owed += 1;
                        if let Err(error) = host.remote.send(now, vec![Envelope::Cancel(api::EnvelopeCancel { route: 0, call: RETAIN })]) { host.failed.get_or_insert(error.to_string()); }
                    }
                }
                continue
            }
            let owed = retained.owed;
            let (asked, take) = (replacing.asked, replacing.take.take());
            let Some(pane) = host.pane.as_ref() else { continue };
            let pane = Pane { pid: pane.pid, launcher: pane.launcher.clone(), shell: None, tty: pane.tty, scope: pane.scope.clone(), consent: pane.consent.clone(),
                destination: pane.destination.clone(), said: false, questions: BTreeMap::new(), terminal: None, master: None, hidden: None, handover: None };
            let Some(opened) = self.hosts.get_mut(&replacement) else { continue };
            // Its route is the launcher's pane's (the app's tab finds it there), no shell yet.
            if opened.replaced.is_none() {
                opened.pane = Some(pane);
                opened.replaced = Some(Replaced { route, take: Take::No });
                for origin in self.panes.borrow_mut().origins.values_mut().filter(|origin| origin.route == Some(route)) { origin.route = Some(replacement); }
            }
            if !opened.given { continue }
            let on = opened.transport;
            // The launcher's udp.open: what was called on the route is answered first (Opened::step asks it then).
            if let Some(call) = take && let Some(pane) = &mut opened.pane && let Some(replaced) = &mut opened.replaced {
                pane.handover = Some(Handover { since: now, before: out.numbers.get(&replacement).map(crate::relay::Table::pending).unwrap_or_default(), held: Vec::new(), due: true });
                replaced.take = Take::Waiting(call);
            }
            let took = match opened.replaced.as_mut().map(|r| std::mem::replace(&mut r.take, Take::No)) {
                Some(Take::Took(result)) => Some(result),
                Some(other) => { opened.replaced.as_mut().expect("matched").take = other; None }
                None => None,
            };
            let host = self.hosts.get_mut(&route).expect("listed above");
            let replacing = host.retained.as_mut().and_then(|r| r.replacing.as_mut()).expect("listed above");
            if on == Some(HostTransport::UDP) && !replacing.forward_agent && !replacing.exited { replacing.exited = true; replacing.exit(); }
            if !asked && owed == 0 {
                replacing.asked = true;
                let open = Envelope::Call(api::EnvelopeCall { route: 0, call: RETAIN, part: commands::SshOpen::PART, command: commands::SshOpen::ID, params: replacing.params.encoded() });
                let mut messages = Vec::new();
                if replacing.forward_agent {
                    let notice = Notify::Ssh(notify::Ssh::Opened(SshOpened { route: 0, destination: replacing.params.destination.clone(),
                        master: Some(replacing.master.clone()), ..Default::default() }));
                    let (part, notify) = notice.id();
                    messages.push(Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify, data: notice.encoded() }));
                }
                messages.push(open);
                if let Err(error) = host.remote.send(now, messages) { host.failed.get_or_insert(error.to_string()); }
            }
            // The host answered the launcher: it is the route's client now; its Door carries the route, what waited goes there.
            let Some(result) = took else { continue };
            let mut taker = self.hosts.remove(&route).expect("listed above");
            // The login goes on under the replacement's route: the app's later close of this one is a release (as `resume`'s).
            self.ended.insert(route, route + 1);
            let answered = taker.remote.send(now, vec![Envelope::Result(result)]);
            let mut retained = taker.retained.take().expect("listed above");
            retained.master = retained.replacing.take().filter(|replacing| replacing.forward_agent).map(Box::new);
            (retained.detached, retained.carrier) = (false, None);
            let opened = self.hosts.get_mut(&replacement).expect("given above");
            let held = opened.pane.take().and_then(|p| p.handover).map(|h| h.held).unwrap_or_default();
            // What was called on the route through the Reconnect's own connection and is still unanswered (its wait,
            // `Handover`, was past its bound) goes with that connection: each caller hears it lost, as at a route's end.
            // What waited (`held`) goes on the launcher's.
            let waited: Vec<u64> = held.iter().filter_map(|envelope| match envelope { Envelope::Call(call) => Some(call.call), _ => None }).collect();
            for (_, owner, envelope) in out.numbers.get_mut(&replacement).map(|table| table.lose(|call| !waited.contains(&call))).unwrap_or_default() {
                let Envelope::Result(result) = envelope else { unreachable!("lost answers results") };
                let envelope = Envelope::Result(EnvelopeResult { route: replacement, ..result });
                match owner.flatten() { Some(part) => out.came(Some(part), envelope), None => out.completed.push(envelope) }
            }
            opened.remote.adopt(taker.remote);
            (opened.pane, opened.retained, opened.replaced) = (taker.pane.take(), Some(retained), None);
            if let Some(pane) = &mut opened.pane { (pane.shell, pane.terminal, pane.master) = (None, None, None); }
            if let Err(error) = answered.and_then(|()| opened.remote.send(now, held)) { opened.failed.get_or_insert(error.to_string()); }
        }
        // A Reconnect's route whose login went meanwhile (the app ended it): it goes too.
        let orphans: Vec<u64> = self.hosts.iter().filter(|(_, h)| h.replaced.as_ref().is_some_and(|r| !self.hosts.get(&r.route).is_some_and(|h| h.retained.as_ref().is_some_and(|r| r.replacing.is_some())))).map(|(r, _)| *r).collect();
        for route in orphans { self.gone(route, Some("its SSH login ended".into()), now, out); }
    }

    /// A route this side opened for a retained login, its launcher not there yet: the app's Disconnect or close of it
    /// ends this side's carrier; the launcher stays retained for the next Reconnect.
    pub(super) fn replacement(&self, route: u64) -> bool {
        self.hosts.get(&route).is_some_and(|h| h.replaced.is_some())
    }

    /// The app's answer to a Reconnect's askpass question (`Askpass`); false: none asked it.
    pub(super) fn askpass_answered(&mut self, result: &EnvelopeResult) -> bool {
        let tape = self.tape.clone();
        self.hosts.values_mut().filter_map(|h| h.retained.as_mut()?.replacing.as_mut())
            .any(|r| r.askpass.answer(&tape, &format!("ssh/reconnect.{}/askpass", r.call), result))
    }
}

impl Replacing {
    /// Cancelling the preflight drops/reaps its query and never creates an authentication pane.
    pub(super) fn checking(&self, call: u64) -> bool { self.call == call && self.check.is_some() }

    /// Its master ends (`ssh -O exit`, on a thread of its own: nothing waits for it here).
    fn exit(&self) {
        let api::SshTransport::Openssh(transport) = &self.params.transport else { return };
        let program = transport.command[0].clone();
        let arguments = ["-F", "/dev/null", "-S", &self.master, "-O", "exit", &self.params.destination].map(String::from);
        let _ = std::thread::Builder::new().name("ssh.replacement-exit".into()).spawn(move || std::process::Command::new(program).args(arguments)
            .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status());
    }

}

/// However it ends, its master's directory goes (a replay made none).
impl Drop for Replacing {
    fn drop(&mut self) {
        let Some((path, directory)) = self.held.clone() else { return };
        if !self.forward_agent { let _ = std::fs::remove_dir_all(&path); return; }
        let api::SshTransport::Openssh(transport) = &self.params.transport else { return };
        let (program, master, destination) = (transport.command[0].clone(), self.master.clone(), self.params.destination.clone());
        let _ = std::thread::Builder::new().name("ssh.agent-master-exit".into()).spawn(move || {
            if let Ok(mut child) = std::process::Command::new(program).args(["-F", "/dev/null", "-S", &master, "-O", "exit", "--", &destination])
                .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn() {
                let started = std::time::Instant::now();
                while matches!(child.try_wait(), Ok(None)) && started.elapsed() < std::time::Duration::from_secs(3) { std::thread::sleep(std::time::Duration::from_millis(10)); }
                let _ = child.kill(); let _ = child.wait();
            }
            let _ = std::fs::remove_dir_all(path);
            drop(directory);
        });
    }
}

impl Auth {
    /// Its terminal's lease ends (the pane already retired).
    fn close(&mut self) {
        self.pane = None;
        if let Some(mut lease) = self.lease.take() && let Err(error) = lease.close(|| {}) { self.failure.get_or_insert(error.to_string()); }
    }
}

#[cfg(test)]
#[path = "replace.test.rs"]
mod tests;
