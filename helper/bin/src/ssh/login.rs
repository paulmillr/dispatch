//! The old HostProcessWatcher/HostRegistry login scope, shared by wrapped and observed SSH.
use messages::api::SshDestination;
use std::{io::{self, Read}, os::fd::AsRawFd, process::{Child, ChildStdout, Command, Stdio}, os::unix::process::CommandExt};
use crate::{io::nonblocking, reactor::Reactor};

/// Upstream SSHSessionEnvironment: the terminal's values selected by this connection's resolved SendEnv, bounded
/// and kept for its channels. The server still decides which of these it accepts.
pub(crate) fn session_environment(configuration: &str, environment: std::collections::BTreeMap<String, String>) -> std::collections::BTreeMap<String, String> {
    fn matches(text: &[u8], glob: &[u8]) -> bool {
        let (mut t, mut g, mut star, mut mark) = (0, 0, None, 0);
        while t < text.len() {
            if g < glob.len() && (glob[g] == b'?' || glob[g] == text[t]) && glob[g] != b'*' { t += 1; g += 1; }
            else if g < glob.len() && glob[g] == b'*' { star = Some(g); mark = t; g += 1; }
            else if let Some(at) = star { g = at + 1; mark += 1; t = mark; }
            else { return false; }
        }
        while g < glob.len() && glob[g] == b'*' { g += 1; }
        g == glob.len()
    }
    let patterns: Vec<_> = configuration.lines().filter_map(|line| setting(line, "sendenv")).filter(|pattern| !pattern.starts_with('-')).collect();
    let (mut result, mut bytes) = (std::collections::BTreeMap::new(), 0);
    for (name, value) in environment {
        if result.len() == 64 { break; }
        if name.is_empty() || !name.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric()) || name.starts_with("DISPATCH_")
            || !patterns.iter().any(|pattern| matches(name.as_bytes(), pattern.as_bytes())) || bytes + name.len() + value.len() > 32_768 { continue; }
        bytes += name.len() + value.len();
        result.insert(name, value);
    }
    result
}

/// Mux clients using -F /dev/null name each selected variable themselves; inherited values alone are not sent.
pub(crate) fn send_environment(environment: &std::collections::BTreeMap<String, String>) -> Vec<String> {
    environment.keys().flat_map(|name| ["-o".into(), format!("SendEnv={name}")]).collect()
}

/// The verified launcher still has the terminal environment it was exec'd with, even while stopped for reconnect.
/// Select only SendEnv names before returning values from the process reader, then apply the aggregate limits.
pub(crate) fn session_environment_of(process: &messages::api::SshProcess, configuration: &str) -> io::Result<std::collections::BTreeMap<String, String>> {
    let values = crate::process::variables_matching(process, |name| !session_environment(configuration,
        [(name.to_string(), String::new())].into_iter().collect()).is_empty())?;
    Ok(session_environment(configuration, values.into_iter().filter_map(|(name, value)| Some((name, String::from_utf8(value).ok()?))).collect()))
}

pub(crate) fn forwards_agent(configuration: &str) -> bool {
    configuration.lines().any(|line| setting(line, "forwardagent").is_some_and(|value| !["no", "false"].iter().any(|no| value.eq_ignore_ascii_case(no))))
}

/// A typed `ssh` login, read as OpenSSH reads its arguments (upstream TerminalMachine SSHShell.parse): options, the
/// destination, options again unless `--` came before the destination (`ssh host -l user`), then the remote command.
pub(crate) fn invocation(executable: &str, arguments: &[String]) -> Option<SshDestination> {
    const VALUES: &str = "BbcDEeFIiJLlmOopQRSWw";
    if std::path::Path::new(executable).file_name()? != "ssh" { return None; }
    let (mut at, mut tty, mut command) = (1, false, false);
    // One round of options from `at`: what is kept and whether `--` ended it; None leaves ssh unfollowed.
    let mut round = |at: &mut usize| -> Option<(Vec<String>, bool)> {
        let mut kept = Vec::new();
        while let Some(value) = arguments.get(*at) {
            if value == "--" { *at += 1; return Some((kept, true)); }
            if !value.starts_with('-') || value == "-" { break; }
            let flags: Vec<_> = value[1..].chars().collect();
            for (position, flag) in flags.iter().enumerate() {
                if "GNnfsV".contains(*flag) { return None; }
                if *flag == 't' { tty = true; continue; }
                if *flag == 'T' { command = true; continue; }
                if VALUES.contains(*flag) {
                    if "OWQ".contains(*flag) { return None; }
                    let argument = if position + 1 < flags.len() { flags[position + 1..].iter().collect() }
                        else { *at += 1; arguments.get(*at)?.clone() };
                    if !"DLR".contains(*flag) { kept.extend([format!("-{flag}"), argument]); }
                    break;
                }
                kept.push(format!("-{flag}"));
            }
            *at += 1;
        }
        Some((kept, false))
    };
    let (first, terminated) = round(&mut at)?;
    let destination = arguments.get(at)?.clone();
    if destination.is_empty() || destination.starts_with('-') { return None; }
    at += 1;
    let mut later = Vec::new();
    if !terminated && at < arguments.len() {
        let (second, _) = round(&mut at)?;
        // Dispatch's commands put every option before the destination. OpenSSH keeps the first user it reads: a
        // `user@` destination's wins over a `-l` after it, which would win once moved in front.
        let mut rest = &second[..];
        while let Some(option) = rest.first() {
            let pair = option.len() == 2 && option[1..].chars().next().is_some_and(|flag| VALUES.contains(flag));
            let take = if pair { 2 } else { 1 }.min(rest.len());
            if !(option == "-l" && destination.contains('@')) { later.extend(rest[..take].iter().cloned()); }
            rest = &rest[take..];
        }
    }
    if !(tty || (!command && at == arguments.len())) { return None; }
    Some(SshDestination { executable: executable.into(), destination, options: first.into_iter().chain(later).collect(), account: None, configuration_fingerprint: None })
}

pub(crate) fn configuration(mut scope: SshDestination, value: &str) -> SshDestination {
    let keys = ["hostname", "user", "port", "proxyjump", "proxycommand", "hostkeyalias"];
    let normalized = value.replace("\r\n", "\n");
    let lines: Vec<_> = normalized.lines().filter(|line| line.split_whitespace().next().is_some_and(|key| keys.contains(&key.to_ascii_lowercase().as_str()))).collect();
    let values = |key: &str| lines.iter().filter_map(move |line| setting(line, key)).collect::<Vec<_>>();
    let users = values("user");
    if users.len() == 1 && !values("hostname").is_empty() && !values("port").is_empty() {
        scope.account = Some(users[0].into());
        scope.configuration_fingerprint = Some(messages::sha256::hash(lines.join("\n").as_bytes()).iter().map(|b| format!("{b:02x}")).collect());
    }
    scope
}

/// Upstream SSHReconnectLogin.authenticateSilently: an automatic (BatchMode) login OpenSSH refused (a password or
/// passphrase it would ask for, a changed host key) is "refused", which automatic reconnect leaves for Reconnect; any
/// other failure "unreachable", which it tries again. In ssh's last stderr line, as the app reads a helper's error
/// ("code: message").
pub(crate) fn failure(errors: &[u8], destination: &str) -> io::Error {
    let errors = String::from_utf8_lossy(errors);
    let line = errors.lines().filter(|line| !line.is_empty()).last().map(|line| line.trim().to_string());
    let lower = errors.to_lowercase();
    let refused = ["permission denied", "host key verification failed", "host identification has changed",
        "too many authentication failures", "no more authentication methods"].iter().any(|phrase| lower.contains(phrase));
    let (kind, code, otherwise) = if refused { (io::ErrorKind::PermissionDenied, "refused", "SSH refused the login.".to_string()) }
        else { (io::ErrorKind::HostUnreachable, "unreachable", format!("SSH could not reach {destination}.")) };
    io::Error::new(kind, format!("{code}: {}", line.unwrap_or(otherwise)))
}

/// How an ssh that said nothing ended, in words.
pub(crate) fn exited(status: Option<i32>) -> String {
    match status {
        Some(status) => format!("SSH ended with exit status {status} and gave no reason."),
        None => "SSH was stopped before the login finished.".into(),
    }
}

/// `key`'s value on a line of `ssh -G` (the rest of the line after the key); none on another key's line.
pub(crate) fn setting<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let mut fields = line.splitn(2, char::is_whitespace);
    fields.next()?.eq_ignore_ascii_case(key).then(|| fields.next().unwrap_or("").trim()).filter(|v| !v.is_empty())
}

/// A bounded, nonblocking `ssh -G`. The caller's loop owns its child and reaps it even on cancellation.
pub(crate) struct Configuration {
    child: Child,
    output: ChildStdout,
    reactor: Reactor,
    /// Until its exit is heard (then dropped: a pidfd stays readable).
    exit: Option<crate::reactor::Exit>,
    bytes: Vec<u8>,
    scope: SshDestination,
    pub deadline: u64,
    eof: bool,
    reaped: bool,
    consent: Option<SshDestination>,
}
impl Configuration {
    pub fn new(executable: &str, arguments: &[String], now: u64) -> Option<Self> {
        let scope = invocation(executable, arguments)?;
        let mut command = Command::new(executable);
        command.args(["-G", "-o", "ClearAllForwardings=no"]).args(&arguments[1..]);
        Self::start(command, scope, now)
    }

    pub fn start(mut command: Command, scope: SshDestination, now: u64) -> Option<Self> {
        Self::of(command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).process_group(0).spawn().ok()?, scope, now)
    }
    pub(crate) fn of(mut child: Child, scope: SshDestination, now: u64) -> Option<Self> {
        let output = child.stdout.take().expect("configuration stdout is piped");
        let setup = (|| -> io::Result<(Reactor, Option<crate::reactor::Exit>)> {
            nonblocking(output.as_raw_fd())?;
            let mut reactor = Reactor::new()?;
            let exit = reactor.ours(child.id())?;
            reactor.interest(output.as_raw_fd(), true, false)?;
            Ok((reactor, exit))
        })();
        let (reactor, exit) = match setup { Ok(value) => value, Err(_) => { unsafe extern "C" { fn kill(pid: i32, signal: i32) -> i32; } unsafe { kill(-(child.id() as i32), 9); } let _ = child.wait(); return None; } };
        Some(Self { child, output, reactor, exit, bytes: Vec::new(), scope, deadline: now.saturating_add(2000), eof: false, reaped: false, consent: None })
    }
    pub fn fds(&self) -> Vec<(i32, bool)> { vec![(self.reactor.fd(), false)] }
    pub fn consent(&self) -> Option<SshDestination> { self.consent.clone() }
    /// Cancellation seals the job; its owner keeps driving it until step has reaped the child.
    pub fn cancel(&mut self) {
        if !self.reaped { unsafe extern "C" { fn kill(pid:i32,signal:i32)->i32; } unsafe { kill(-(self.child.id() as i32),9); } }
    }
    #[cfg(test)]
    pub fn reaped(&self) -> bool { self.reaped }
    fn reap(&mut self) -> io::Result<std::process::ExitStatus> {
        unsafe extern "C" { fn kill(pid: i32, signal: i32) -> i32; }
        // The leader is still our unreaped child, so its group cannot have been reused.
        unsafe { kill(-(self.child.id() as i32), 9); }
        let result = self.child.wait();
        self.reaped = true;
        result
    }
    pub fn step(&mut self, now: u64) -> Option<SshDestination> {
        Some(match self.read(now)? {
            Some(bytes) => {
                let value=String::from_utf8_lossy(&bytes);
                self.consent=crate::parts::permission::consent(&self.scope,&value);
                configuration(self.scope.clone(),&value)
            }
            None => self.scope.clone(),
        })
    }
    /// Raw bounded command output; replay runs the same configuration parser as a live observation.
    pub fn read(&mut self, now:u64) -> Option<Option<Vec<u8>>> {
        assert!(!self.reaped, "a completed configuration is removed by its owner");
        // The end of its output may come after its exit (a child forked meanwhile holds the pipe's write end until it
        // execs).
        if self.reactor.poll().ok().flatten().is_some_and(|ready| self.exit.as_ref().is_some_and(|exit| exit.matches(ready))) { self.exit = None; }
        let exited = self.exit.is_none();
        let mut failed = false;
        let mut bytes = [0; 65536];
        if !self.eof { for _ in 0.. {
            match self.output.read(&mut bytes) {
                Ok(0) => { self.eof = true; let _ = self.reactor.interest(self.output.as_raw_fd(), false, false); break; }
                Ok(n) if n <= 1_048_576 - self.bytes.len() => self.bytes.extend_from_slice(&bytes[..n]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                _ => { failed = true; break; }
            }
        } }
        if (exited && self.eof) || failed || now >= self.deadline {
            let status = self.reap();
            return Some((exited && self.eof && !failed && status.is_ok_and(|s|s.success())).then(||std::mem::take(&mut self.bytes)));
        }
        None
    }
}
impl Drop for Configuration {
    fn drop(&mut self) { if !self.reaped { let _ = self.reap(); } }
}

/// Which options a generated master sets itself. Unlike the old app launcher, the helper's initial master also uses
/// -N; it does not set -f, StdinNull, BatchMode or ConnectTimeout. A Match setting those still counts at that stage.
#[derive(Clone, Copy)]
pub(crate) enum LoginKind { Initial, Reconnect, SilentReconnect }

impl LoginKind {
    /// Upstream SSHResolvedConnection: compare every other key, including unknown keys and ordered repeated values.
    pub(crate) fn differences(self, approved: &str, actual: &str) -> Vec<String> {
        let own = |key: &str| ["controlmaster", "controlpath", "controlpersist", "requesttty", "sessiontype",
            "serveraliveinterval", "serveralivecountmax", "clearallforwardings"].contains(&key)
            || !matches!(self, Self::Initial) && ["forkafterauthentication", "stdinnull"].contains(&key)
            || matches!(self, Self::SilentReconnect) && ["batchmode", "connecttimeout"].contains(&key);
        let fields = |configuration: &str| {
            let mut result = std::collections::BTreeMap::<String, Vec<String>>::new();
            for line in configuration.lines().map(str::trim_start).filter(|line| !line.is_empty()) {
                let end = line.find(char::is_whitespace).unwrap_or(line.len());
                let key = line[..end].to_ascii_lowercase();
                if !own(&key) { result.entry(key).or_default().push(line[end..].trim_start().into()); }
            }
            result
        };
        let (a, b) = (fields(approved), fields(actual));
        a.keys().chain(b.keys()).collect::<std::collections::BTreeSet<_>>().into_iter()
            .filter(|key| a.get(*key) != b.get(*key)).cloned().collect()
    }

    /// No connection is made by the probe. A failed read, like any unapproved difference, keeps integration off.
    pub(crate) fn refusal(self, approved: &str, actual: Option<&str>) -> Option<String> {
        let Some(actual) = actual else { return Some("its SSH configuration could not be read again".into()) };
        let differences = self.differences(approved, actual);
        if differences.is_empty() { return None }
        let shown = differences.iter().take(4).map(String::as_str).collect::<Vec<_>>().join(", ")
            + if differences.len() > 4 { ", …" } else { "" };
        Some(format!("its SSH configuration resolves differently for Dispatch's own ssh ({shown}), as with Match on the command or session type"))
    }
}

/// What every master adds after the connection's own options (upstream SSHKeepalive, 2dc162c9
/// Dispatch/SSH/SSHInvocation.swift:89-108): a keepalive every 15 s, the link given up after 8 unanswered (about two
/// minutes), so a link that died while idle ends its master instead of waiting for TCP's two-hour keepalive, while a blip
/// of 40 s or so is survived. OpenSSH uses the first value it is given, so these follow the user's `-o` options; none when
/// the connection's `ssh -G` (`configuration`, which ssh_config feeds) already sets an interval. Channels over the
/// master's socket inherit it.
pub(crate) fn keepalive(configuration: Option<&str>) -> &'static [&'static str] {
    let own = configuration.is_some_and(|text| text.lines().any(|line| setting(line, "serveraliveinterval").is_some_and(|value| value != "0")));
    if own { &[] } else { &["-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=8"] }
}

/// OpenSSH's multiplexed interactive close notice. Quiet/error-only log levels suppress it; the resolved
/// HostName, not the user's alias or user@destination, names the connection. Only normal terminal exit calls this.
pub(crate) fn closed_notice(configuration: &str) -> Option<String> {
    let value = |key: &str| configuration.lines().find_map(|line| setting(line, key));
    if value("loglevel").is_some_and(|level| ["quiet", "fatal", "error"].iter().any(|quiet| level.eq_ignore_ascii_case(quiet))) { return None; }
    let host = value("hostname")?;
    Some(format!("Shared connection to {host} closed.\r\n"))
}
