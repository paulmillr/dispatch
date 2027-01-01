//! `dispatch-helper` on the new protocol (README "Use"), with the ssh transports of the build that runs it (`main`):
//!
//! - `dispatch-helper local`: the app's surface over standard input and output: its commands in, their results and
//!   notifications out (surface.rs); the hosts it opens (ssh.open) are its routes. What ssh.open runs on the host
//!   too (asked for its heartbeat: surface.rs `HEARTBEAT`), where its `udp.open` forks `udp`.
//! - `dispatch-helper udp`: udp.open's server (host.rs `udp`): the host over UDP, its socket on standard input and its
//!   key in the environment, detached, so it outlives the ssh that asked for it.
//! - `dispatch-helper ssh [--ssh=CMD] [--server=PATH] [--pipe|--udp] [SSH OPTIONS] HOST`: a single viewer of the host's
//!   `local` helper, drawing a native pane of it here; in a pane of a local, attached to that local too, which shares
//!   the host's route with the app. UDP is the default (SSH kept if UDP cannot connect); `--pipe` stays on SSH's
//!   channel. Closing the viewer ends the host.
//!
//! The same executable runs a typed program (`launch KEY ARGS`, or run as `codex`, `pi`), its native hook
//! (`hook KEY [ENDPOINT]`), and the renderer.
use crate::ssh::Provider;
use crate::{assemble, host, surface, udp, view};
use messages::api::{SshOpenParams, SshTransport, SshTransportOpenssh};
use std::ffi::OsString;
use std::fs::File;
use std::net::UdpSocket;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::process::ExitCode;
use crate::udp::{key::Key, conn, way::Way};

/// The helper's command line; `open` makes the ssh transports ssh.open, `ssh` and `call` use.
pub fn main(provider: Provider) -> ExitCode {
    // Git runs this executable as gpg only to verify a signature (parts/git/gpg.rs).
    if let Some(code) = crate::gpg::wrapper() { return ExitCode::from(code as u8); }
    // A build run from the host's store stays while it runs (0.1.9 hooks/storage.rs `version`).
    #[cfg(feature = "local")]
    let _held = crate::executable::hold();
    // Run as a typed program's name: that program's launch.
    let name = std::env::args_os().next().map(PathBuf::from);
    let alias = name.as_ref().and_then(|p| p.file_name()?.to_str()).and_then(|n| assemble::TYPED.iter().find(|(program, _)| *program == n));
    let args: Vec<OsString> =
        alias.map(|(_, key)| vec!["launch".into(), (*key).into()]).unwrap_or_default().into_iter().chain(std::env::args_os().skip(1)).collect();
    let text: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
    // A one-shot local task never joins a running helper, reads its journal or starts a relay.
    #[cfg(target_os = "macos")]
    if text.first().map(String::as_str) == Some("isolate") {
        return finish(crate::isolate::run(&args[1..]).map(Done::Exit));
    }
    // What no running helper holds goes (0.1.9 hooks.rs:233-235 `storage::collect`); an uninstall touches only what it
    // lists (its dry run nothing).
    #[cfg(feature = "local")]
    if !matches!(text.first().map(String::as_str), Some("uninstall" | "uninstall-hooks")) { crate::executable::collect(); }
    #[cfg(feature = "capture")]
    if text.first().map(String::as_str) == Some("capture") {
        return match captures::tools::run(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => { note!("capture: {error}"); ExitCode::FAILURE }
        };
    }
    // `wait` only gates an exec: the program it starts records itself.
    if text.first().map(String::as_str) == Some("wait") {
        return finish((|| {
            use std::io::Read;
            let fd = text.get(1).and_then(|s| s.parse::<i32>().ok()).filter(|fd| *fd >= 0).ok_or_else(|| std::io::Error::other("missing start descriptor"))?;
            let program = args.get(2).ok_or_else(|| std::io::Error::other("missing command"))?;
            inherit(fd, false)?;
            // SAFETY: inherited exclusively by this command; fcntl above verified it is open.
            let mut gate = unsafe { File::from_raw_fd(fd) };
            let mut ready = [0];
            gate.read_exact(&mut ready)?;
            if ready != [1] { return Err(std::io::ErrorKind::InvalidData.into()); }
            drop(gate);
            let mut command = std::process::Command::new(program);
            command.args(&args[3..]);
            Ok(Done::Exec(command))
        })());
    }
    // The transport every host it opens takes (relay.rs `Mode`), read once, as it starts.
    finish(crate::relay::Mode::start().and_then(|_| command(provider, &args, &text)))
}

/// What a command leaves to do once its capture finished: both end the process without running destructors.
enum Done {
    Exit(i32),
    Exec(std::process::Command),
}

fn finish(result: std::io::Result<Done>) -> ExitCode {
    use std::os::unix::process::CommandExt;
    let error = match result {
        Ok(Done::Exit(code)) => std::process::exit(code),
        Ok(Done::Exec(mut command)) => command.exec(),
        Err(error) => error,
    };
    note!("dispatch-helper: {}", term::osc_text(&error.to_string()));
    ExitCode::FAILURE
}

fn command(provider: Provider, args: &[OsString], text: &[String]) -> std::io::Result<Done> {
    let ended = |result: std::io::Result<()>| result.map(|()| Done::Exit(0));
    match text.first().map(String::as_str) {
        // The shell has already parsed the user's native SSH prefix. Resolve only its executable, keeping argv.
        Some("exec") => {
            let journal=view::journal::Journal::open()?;
            let name=args.get(1).ok_or(std::io::ErrorKind::InvalidInput)?.to_str().ok_or(std::io::ErrorKind::InvalidInput)?;
            let mut command=std::process::Command::new(crate::launch::program(name)?);command.args(&args[2..]);
            drop(journal);Ok(Done::Exec(command))
        },
        Some("tmux") => {
            let journal=view::journal::Journal::open()?;
            let mut command=std::process::Command::new(crate::launch::program("tmux")?);
            let home=std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
            let environment=crate::startup::reentry(&|name|std::env::var_os(name),&home);
            crate::startup::tmux::arguments(&mut command,&args[1..],&environment);
            if let Some(startup)=std::env::var_os("DISPATCH_SSH_STARTUP"){
                let user=std::env::var_os("DISPATCH_SSH_ZDOTDIR").or_else(||std::env::var_os("ZDOTDIR")).or_else(||std::env::var_os("HOME"));
                if let Some(user)=user{command.env("DISPATCH_SSH_ZDOTDIR",user);}
                command.env("ZDOTDIR",&startup);
                let mut data=startup;data.push(":");data.push(std::env::var_os("XDG_DATA_DIRS").unwrap_or_else(||"/usr/local/share:/usr/share".into()));
                command.env("XDG_DATA_DIRS",data);
            }
            drop(journal);Ok(Done::Exec(command))
        },
        Some("stats-worker") => ended(crate::stats::worker(&args[1..])),
        Some("stats-record") => ended(crate::stats::recorder::record()),
        Some("queue-drain") => ended(crate::drain::run()),
        Some("launch") => launch(&args[1..]).map(Done::Exit),
        Some("hook") => ended(hook(&text[1..])),
        Some("uninstall") => crate::uninstall::run(&args[1..], true).map(Done::Exit),
        Some("uninstall-hooks") => crate::uninstall::run(&args[1..], false).map(Done::Exit),
        Some("udp") => ended(udp(provider)),
        // Asked for the heartbeat: ssh.open's, a parent helper on ssh's channel.
        Some("local" | "journal" | "login") => {
            let record = surface::record();
            let git: std::sync::Arc<dyn crate::parts::git::source::Io> = match &args[1..] {
                [] => std::sync::Arc::new(crate::parts::git::source::Native),
                #[cfg(feature = "capture")]
                [flag, socket, root] if flag == "--fixture-io" => std::sync::Arc::new(crate::parts::git::source::Socket::new(socket.into(), root.into(), record.share())?),
                _ => return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid local arguments")),
            };
            ended(stdio().and_then(|(input, output)| {
                let peer = if taken(surface::HEARTBEAT).is_some() { surface::Peer::Ssh } else { surface::Peer::App };
                let told = interop::sys::catch(&[interop::sys::SIGHUP, interop::sys::SIGTERM])?;
                #[cfg_attr(not(feature = "capture"), allow(unused_mut))]
                let mut pipe = surface::Pipe::serving(input, output, peer)?;
                #[cfg(feature = "capture")]
                { pipe.capture = record; }
                #[cfg(not(feature = "capture"))]
                let () = record;
                surface::serve_with_git(Told { link: pipe, told: crate::io::Resource::open(Default::default(),String::new(),Some(told))?, parent: Some(crate::process::parent::Parent::new()?), tape: Default::default() }, provider, peer, git)
            }))
        }
        Some("mosh-view") => view::mosh::view(&args[1..]).map(Done::Exit),
        Some("mosh-client") => interop::client::main(&text[1..]).map(|code|Done::Exit(if code==ExitCode::SUCCESS{0}else{1})),
        Some(kind @ ("ssh" | "mosh")) => login(provider, &args[1..], kind),
        Some("askpass") => askpass(&args[1..]),
        _ => Err(std::io::Error::other("usage: dispatch-helper local | udp | ssh [SSH OPTIONS] HOST | mosh [MOSH OPTIONS] HOST")),
    }
}

/// ssh's SSH_ASKPASS in a Reconnect's authentication terminal (parts/ssh/replace.rs `Askpass`): its prompt goes to the
/// helper that made that terminal, over the socket DISPATCH_ASKPASS names, and on to the app's strip; the answer is
/// printed for ssh, a refusal fails the prompt (status 1).
fn askpass(args: &[OsString]) -> std::io::Result<Done> {
    use std::io::{Read, Write};
    let socket = std::env::var_os("DISPATCH_ASKPASS").ok_or_else(|| std::io::Error::other("DISPATCH_ASKPASS is not set"))?;
    let prompt = args.first().map(|arg| arg.to_string_lossy().into_owned()).unwrap_or_default();
    let hint = std::env::var("SSH_ASKPASS_PROMPT").unwrap_or_default();
    let mut stream = std::os::unix::net::UnixStream::connect(socket)?;
    stream.write_all(format!("{hint}\0{prompt}").as_bytes())?;
    stream.shutdown(std::net::Shutdown::Write)?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer)?;
    let Some((b'1', value)) = answer.split_first() else { return Ok(Done::Exit(1)) };
    let mut out = std::io::stdout();
    out.write_all(value)?;
    out.write_all(b"\n")?;
    Ok(Done::Exit(0))
}

/// Whether a descriptor owned by the caller survives its next exec. Also used only in the command's fork child.
pub(crate) fn inherit(fd: i32, on: bool) -> std::io::Result<()> {
    unsafe extern "C" { fn fcntl(fd: i32, command: i32, ...) -> i32; }
    // SAFETY: F_SETFD takes an integer flag, FD_CLOEXEC; it does not borrow memory or allocate after fork.
    if unsafe { fcntl(fd, 2, i32::from(!on)) } < 0 { return Err(std::io::Error::last_os_error()); }
    Ok(())
}

/// An environment variable that is this helper's alone (its parent's word to it), taken out of the environment: what
/// the helper starts (its shells) does not inherit it.
fn taken(name: &str) -> Option<String> {
    let value = std::env::var(name).ok();
    // SAFETY: taken as the command starts, before any thread reads the environment.
    unsafe { std::env::remove_var(name) };
    value
}

/// The raw standard descriptors (std's stdout buffers by lines, which would hold protocol bytes back).
fn stdio() -> std::io::Result<(File, File)> {
    Ok((File::from(std::io::stdin().as_fd().try_clone_to_owned()?), File::from(std::io::stdout().as_fd().try_clone_to_owned()?)))
}

/// `udp`: udp.open's server (host.rs `udp`): this helper's surface over our UDP protocol (udp.rs), until its viewer
/// says bye, no viewer came, or it is told to end (SIGTERM: udp.close; SIGHUP).
fn udp(provider:Provider)->std::io::Result<()>{
    surface::serve_on(|tape,inputs|server(tape,inputs,None),provider,surface::Peer::Udp,
        #[cfg(feature="local")]
        std::sync::Arc::new(crate::parts::git::source::Native),
    )
}

// Live and replay share inheritance, stdio isolation, directory and discovery policy.
fn server(tape:&crate::tape::Tape,inputs:&crate::io::Inputs,seed:Option<Key>)->std::io::Result<Told<host::Server>>{
    use crate::{io::{Resource,Open},value};
    let key=if tape.replaying(){seed.ok_or(std::io::ErrorKind::Unsupported)?}else{
        let text=taken(host::SERVE).ok_or_else(||std::io::Error::other("no key: `udp` is udp.open's"))?;
        let key=Key::parse(&text).filter(|key|key.to_string()==text).ok_or(std::io::ErrorKind::InvalidData)?;key
    };
    // The existing secret lease validates the inherited request without another key copy.
    let secrets=crate::io::Secrets::default();
    tape.fact("link.bootstrap","serve",value::map(vec![("name",value::text(host::SERVE)),("lease",value::bytes(&secrets.token(&key.0)))]).encoded(),||Ok(Vec::new()),crate::io::unit)?;
    let mut socket=udp::socket::Link::udp_on(tape.clone(),"link".into(),value::signed(0).encoded(),None,||{
        // SAFETY: fd0 is inherited from the parent's validated socket role; clone owns only its duplicate.
        Ok(UdpSocket::from(unsafe{BorrowedFd::borrow_raw(0)}.try_clone_to_owned()?))
    })?;
    let mut null=Open{path:std::path::Path::new("/dev/null"),read:true,write:false,append:false,create:false,exclusive:false,mode:0}.open(tape.clone(),"link.bootstrap/input".into())?;
    null.redirect(0)?;null.close(||{})?;
    let discovery=inputs.input(host::DISCOVERY,||{
        let value=std::env::var_os(host::DISCOVERY);
        // SAFETY: child bootstrap precedes worker and program creation.
        unsafe{std::env::remove_var(host::DISCOVERY)};Ok(value)
    })?.and_then(|value|value.into_string().ok());
    let listener=if discovery.is_some(){
        let socket=Resource::create(tape.clone(),"link.discovery/listener".into(),value::signed(1).encoded(),||{
            // SAFETY: fd1 is the discovery listener inherited by this server.
            Ok(std::os::unix::net::UnixListener::from(unsafe{BorrowedFd::borrow_raw(1)}.try_clone_to_owned()?))
        })?;
        let mut null=Open{path:std::path::Path::new("/dev/null"),read:false,write:true,append:false,create:false,exclusive:false,mode:0}.open(tape.clone(),"link.bootstrap/output".into())?;
        null.redirect(1)?;null.close(||{})?;Some(socket)
    }else{None};
    let port=socket.address()?.port();
    let way=Way::udp(key,ssp::transport::Role::Server,conn::CONFIG,None).map_err(|_|std::io::Error::other("no AES instructions"))?;
    if let Some(home)=inputs.input("HOME",||Ok(crate::home_variable()))?{
        use std::os::unix::ffi::OsStrExt;
        tape.fact("link.bootstrap","chdir",value::bytes(home.as_bytes()).encoded(),||{std::env::set_current_dir(&home)?;Ok(Vec::new())},crate::io::unit)?;
    }
    let told=Resource::create(tape.clone(),"link.told".into(),value::list([interop::sys::SIGHUP,interop::sys::SIGTERM].into_iter().map(|n|value::signed(n.into())).collect()).encoded(),||interop::sys::catch(&[interop::sys::SIGHUP,interop::sys::SIGTERM]))?;
    let link=udp::Stream::new(socket,way,true)?;
    #[cfg(feature="capture")]
    let link=if tape.replaying(){link}else{link.recorded(surface::Recording::open(&format!("udp-{}.rpl.zst",std::process::id()),&udp::STREAMS))};
    Ok(Told{link:host::Server::on(link,listener,port,key,discovery,tape.clone(),inputs)?,told,parent:None,tape:tape.clone()})
}

/// Replay uses only the projected raw cryptographic input; the constructor consumes all other facts.
#[cfg(feature="capture")]
pub fn replayed(tape:&crate::tape::Tape,inputs:&crate::io::Inputs,key:Key)->std::io::Result<impl surface::Link+use<>>{
    let mut link=server(tape,inputs,Some(key))?;
    surface::Link::taped(&mut link,tape,inputs)?;Ok(link)
}

struct Told<L> {
    link: L,
    told: crate::io::Resource<OwnedFd>,
    parent: Option<crate::process::parent::Parent>,
    tape: crate::tape::Tape,
}

impl<L> Told<L> {
    /// Whether it was told to end (SIGHUP, SIGTERM came), kept on the tape when it records or replays.
    fn told(&mut self)->std::io::Result<bool>{
        self.told.effect("caught",crate::value::null(),|signal|Ok(crate::value::list(interop::sys::caught(signal).into_iter().map(|number|crate::value::signed(number.into())).collect()).encoded()),|bytes|{
            let owned=crate::value::read(bytes)?;let rows=crate::value::view(&owned).array().ok_or(std::io::ErrorKind::InvalidData)?;
            let signals=rows.map(|v|v.signed().and_then(|n|i32::try_from(n).ok()).ok_or_else(||std::io::ErrorKind::InvalidData.into())).collect::<std::io::Result<Vec<_>>>()?;
            Ok(!signals.is_empty())
        })
    }
}

impl<L: surface::Link> surface::Link for Told<L> {
    fn taped(&mut self,tape:&crate::tape::Tape,inputs:&crate::io::Inputs)->std::io::Result<()>{self.tape=tape.clone();self.link.taped(tape,inputs)?;self.told.taped(tape,"link.told".into())}
    fn restarted(&mut self) -> bool { self.link.restarted() }
    fn authorized_restart(&mut self) -> bool { self.link.authorized_restart() }
    fn epoch(&self) -> Option<(u16, u64)> { self.link.epoch() }
    fn report(&self) -> Option<messages::api::LocalLink> { self.link.report() }
    fn rto(&self) -> Option<u64> { self.link.rto() }
    fn timing(&mut self, timing: &crate::timing::Timing) { self.link.timing(timing) }
    fn budget(&self, now: u64, class: surface::Class) -> usize {
        self.link.budget(now, class)
    }
    fn busy(&self) -> std::collections::BTreeSet<surface::Stream> { self.link.busy() }

    fn descriptors(&self)->Vec<(crate::io::Descriptor,bool,bool)>{
        self.told.descriptor.iter().cloned().map(|fd|(fd,true,false)).chain(self.link.descriptors()).chain(self.parent.as_ref().map(|parent|(crate::io::Descriptor::Live(parent.fd()),true,false))).collect()
    }

    fn deadline(&self, now: u64) -> Option<u64> {
        self.link.deadline(now)
    }

    fn receive(&mut self, now: u64, ready: &[(bool, bool)]) -> std::io::Result<Option<Vec<messages::api::Envelope>>> {
        if ready.first().is_some_and(|r| r.0) && self.told()? {
            return Ok(None);
        }
        let parent=self.parent.as_ref().filter(|_|ready.last().is_some_and(|r|r.0));
        if let Some((args,event))=self.tape.ready("link.parent","exited",||{
            let parent=parent?;
            match parent.exited(){Ok(None)=>None,answer=>Some((crate::value::null().encoded(),answer.map(|pid|crate::value::unsigned(pid.expect("an observed exit has its parent").into()).encoded())))}
        })?{
            if !crate::value::view(&crate::value::read(&args)?).is_null()
                ||crate::value::view(&crate::value::read(&event?)?).unsigned().is_none_or(|pid|pid<=1){return Err(std::io::ErrorKind::InvalidData.into())}
            return Ok(None)
        }
        let end=ready.len().saturating_sub(usize::from(self.parent.is_some()));
        self.link.receive(now, ready.get(1..end).unwrap_or_default())
    }

    fn send(&mut self, now: u64, envelopes: Vec<messages::api::Envelope>) -> std::io::Result<()> {
        self.link.send(now, envelopes)
    }

    fn end(&mut self, now: u64) {
        self.link.end(now);let _=self.told.close(||{});
    }
}

/// The ssh that authenticates the viewer's master (until it goes on in the background: `login`'s `control`), and its
/// ordinary session, the terminal lent to it while it runs (given back once it ended).
struct Process(std::process::Child, Option<interop::sys::Foreground>);

impl Drop for Process {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) { let _ = self.0.kill(); }
        let _ = self.0.wait();
        drop(self.1.take());
    }
}

/// A mosh login's master as `read` reads a process: the ssh the login started while it runs (authenticating), else the
/// master it went on as, its pid as its socket says it (`check`: "Master running (pid=N)"). The ssh started ends as
/// soon as its master is in the background: one found running that cannot be read any more is that hand-over, and its
/// master is read, as when it had ended before.
fn mastering<T>(started: Option<&mut std::process::Child>, check: impl FnOnce() -> Option<u32>, read: impl Fn(u32) -> Option<T>) -> Option<T> {
    let running = started.and_then(|started| matches!(started.try_wait(), Ok(None)).then(|| started.id()));
    running.and_then(&read).or_else(|| read(check()?))
}

/// Authentication must not proceed if the SSH account or configuration changed.
fn check_login_scope(
    early: Option<Option<messages::api::SshDestination>>,
    before_spawn: impl FnOnce() -> Option<messages::api::SshDestination>,
    authenticated: Option<messages::api::SshDestination>,
) -> std::io::Result<Option<messages::api::SshDestination>> {
    // A refused early observation is authoritative. Only a missing observation may use the frozen baseline.
    let consent = early.unwrap_or_else(before_spawn);
    if authenticated != consent {
        return Err(std::io::Error::other("The SSH account or configuration changed during authentication"));
    }
    Ok(consent)
}

/// Interactive logins view the helper's local; stock passthrough keeps its original terminal and argv.
fn login(provider: Provider, args: &[OsString], kind: &str) -> std::io::Result<Done> {
    use crate::{bootstrap, relay, surface::Link as _};
    use messages::api::{Call, Envelope, Notify, Outcome, PermissionRequest, SshConnecting, SshDestination, SshEnded, SshOpened, commands, notify};
    use std::{io::IsTerminal, os::unix::process::ExitStatusExt, process::{Command, Stdio}, time::Instant};
    // Its record before anything it does (spec: "replays start based on env flag, we need to start them before we did
    // any IO at all!"), closed before a passthrough's exec.
    let mut journal = view::journal::Journal::open()?;
    if let Some(directory) = std::env::var_os("DISPATCH_SSH_DIRECTORY") {
        // This binary's login entry runs before starting any workers; a clone consumes its one-launch override.
        unsafe { std::env::remove_var("DISPATCH_SSH_DIRECTORY"); }
        let _ = std::env::set_current_dir(directory);
    }
    if kind == "mosh" && args.first().is_some_and(|arg|arg == "--plain") {
        drop(journal);let mut command=Command::new(crate::launch::program("mosh")?);command.args(&args[1..]);return Ok(Done::Exec(command));
    }
    let mosh = if kind == "mosh" {
        let parsed = args.iter().map(|s| s.to_str().map(String::from)).collect::<Option<Vec<_>>>().and_then(|a| view::mosh(&a));
        let Some(parsed) = parsed.filter(|_| std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) else {
            drop(journal);
            let mut command = Command::new(crate::launch::program("mosh")?);
            command.args(args);
            return Ok(Done::Exec(command));
        };
        Some(parsed)
    } else { None };
    // As the old SSHLaunch: DISPATCH_SSH_EXECUTABLE names the ssh to run (a path, so quoted), else ssh on PATH.
    let stock = std::env::var("DISPATCH_SSH_EXECUTABLE").ok().filter(|p| !p.is_empty()).map(|p| bootstrap::quote(&p)).unwrap_or_else(|| "ssh".into());
    let (mut native, mut server, mut pipe, mut plain, mut at) = (stock, None, false, false, 0);
    for arg in args.iter().take(if mosh.is_some() { 0 } else { args.len() }) {
        match arg.to_str() {
            Some("--plain") => plain = true,
            Some("--pipe") => pipe = true,
            Some("--udp") => pipe = false,
            Some(s) if s.starts_with("--ssh=") => native = s[6..].into(),
            Some(s) if s.starts_with("--server=") => server = Some(s[9..].into()),
            _ => break,
        }
        at += 1;
    }
    let arguments = &args[at..];
    if let Some(mosh) = &mosh { native = mosh.options.get("ssh").cloned().unwrap_or_else(|| "ssh".into()); }
    // Let the shell parse the stock command's quoting and assignments, then replace it with the program so the
    // process guard owns the actual SSH process. Append argv without passing it through the shell parser.
    let helper=std::env::current_exe()?;
    let helper=bootstrap::quote(helper.to_str().ok_or(std::io::ErrorKind::InvalidData)?);
    // `execute` ends it: the helper's exec of those words (with `policy` after the program), or the words printed.
    let script = |execute:&str| format!(r#"set -- {native} "$@"
for word
do
    case "$word" in
        *=*) name=${{word%%=*}}
             case "$name" in ''|[0-9]*|*[!a-zA-Z0-9_]*) break;; esac
             export "$word"
             shift;;
        *) break;;
    esac
done
{execute}
"#);
    let exec = |policy:&[&str]| script(&if policy.is_empty(){format!("exec {helper} exec \"$@\"")}else{
        let policy=policy.iter().map(|word|bootstrap::quote(word)).collect::<Vec<_>>().join(" ");
        format!("program=$1\nshift\nexec {helper} exec \"$program\" {policy} \"$@\"")
    });
    let native = vec!["/bin/sh".to_string(), "-c".into(), exec(&[]), "ssh".into()];
    let program = &native[0];
    if plain {
        drop(journal);
        let mut command = Command::new(program);command.args(&native[1..]).args(arguments);
        return Ok(Done::Exec(command));
    }
    let parsed = if let Some(mosh) = &mosh {
        let options = match mosh.options.get("family").map(String::as_str) { Some("inet") => vec!["-4".into()], Some("inet6") => vec!["-6".into()], _ => Vec::new() };
        let command = (!mosh.command.is_empty()).then(|| mosh.command.iter().map(|arg| bootstrap::quote(arg)).collect::<Vec<_>>().join(" "));
        Some((mosh.host.clone(), options, command))
    } else { arguments.iter().map(|s| s.to_str().map(String::from)).collect::<Option<Vec<_>>>().and_then(|a| view::typed(&a)) };
    let Some((destination, options, command)) = parsed.filter(|_| std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) else {
        drop(journal);
        let mut command = Command::new(program);
        command.args(&native[1..]).args(arguments);
        return Ok(Done::Exec(command));
    };
    // Its socket, where a local finds it by its process (spec: "when we start, we open socket"); what a local hears there
    // first: connecting, to the destination as typed until ssh's configuration is read.
    let path = host::run().join("ssh.sock");
    let mut door = view::Door::bind(&path)?;
    // Its run directory, made by the bind: removed when the login ends, however it ends (its socket and its master's).
    let _run = crate::launch::Directory::owned(path.parent().expect("a run directory"))?;
    let (directory, _) = surface::socket(&path)?;
    let (start, pid) = (Instant::now(), std::process::id());
    let connecting = |scope| Notify::Ssh(notify::Ssh::Connecting(SshConnecting { route: 0, scope, pid }));
    let ended = |why: String| Notify::Ssh(notify::Ssh::Ended(SshEnded { route: 0, why, ..Default::default() }));
    door.say(&mut journal, 0, &connecting(SshDestination { destination: destination.clone(), ..Default::default() }))?;
    // What a local sends before the host is there: sent once it is.
    let mut queued = Vec::new();
    // The master's child closes CLOEXEC fds; its path therefore names our still-open directory.
    let named = |name: &str| if cfg!(target_os = "linux") { format!("/proc/{pid}/fd/{}/{name}", directory.as_raw_fd()) }
        else { path.with_file_name(name).to_string_lossy().into_owned() };
    let master = named("master");
    let notes = interop::sys::catch(&[interop::sys::SIGHUP, interop::sys::SIGTERM, interop::sys::SIGINT])?;
    // Its master authenticates on the terminal, then goes on in the background as the old launcher's did
    // (ControlPersist): out of the terminal's session, so the terminal a client hands it (the ordinary session's ssh
    // does) is never one it is stopped on (SIGTTIN outside the foreground group). No idle limit: a consent can take any
    // time with no client. Asked over its socket (`ssh -O`, without configuration as the helper's exec): its process,
    // its end, until the helper session ends or stock mosh takes over.
    let control = ["-oControlMaster=yes", "-oControlPersist=yes", "-S", &master, "-N"];
    // This connection's `ssh -G` (none when it fails or takes longer than a lookup may).
    let configuration = |query: Command| {
        let mut read = crate::ssh::Configuration::start(query, Default::default(), 0)?;
        read.deadline = crate::parts::permission::ssh::LOOKUP;
        let started = Instant::now();
        for _ in 0.. {
            if let Some(bytes) = read.read(crate::io::ms(started)) { return bytes.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()) }
            crate::io::wait(&read.fds(), Some(50));
        }
        unreachable!()
    };
    let configured = || {
        let mut query = Command::new(program);
        query.args(&native[1..]);
        crate::parts::permission::ssh::configuration_options(&mut query, &options);
        query.arg(&destination);
        if let Some(command) = &command { query.arg(command); }
        configuration(query)
    };
    // As upstream, a configured user master stays entirely native: never replace it with a private connection.
    let initial_configuration = configured();
    if mosh.is_none() && initial_configuration.as_deref().is_some_and(view::configured_master) {
        drop((journal, door, directory, notes));
        let mut command = Command::new(program);
        command.args(&native[1..]).args(arguments);
        return Ok(Done::Exec(command));
    }
    // Its master's keepalive, after the connection's own options (`crate::ssh::keepalive`).
    let alive = crate::ssh::keepalive(initial_configuration.as_deref());
    // Resolve the exact master argv, through the same executable recipe and automatic policy as the real launch.
    let generated = |policy: &[&str], reconnect: bool| {
        let mut recipe = native.clone(); recipe[2] = exec(policy);
        let mut query = Command::new(program);
        query.args(&recipe[1..]).args(["-G", "-o", "ClearAllForwardings=no"]).args(control);
        if reconnect { query.arg("-f"); }
        query.args(&options).args(alive).arg(&destination);
        configuration(query)
    };
    let ask = |command: &str| Command::new(program).args(&native[1..]).args(["-F", "/dev/null", "-S", &master, "-O", command]).arg(&destination).stdin(Stdio::null()).output();
    // The login's ssh as it runs it (its consent scope's executable and options, as mosh's scope names what its master
    // runs): its prefix's words as the shell parses them (DISPATCH_SSH_EXECUTABLE, else ssh, or --ssh=), its program as
    // `exec` resolves it (launch::program: never Dispatch's own `ssh` wrapper a native pane's PATH starts with, which
    // would name a scope no grant was given for), with the typed options; what `ssh -G` resolves for it is the rest of
    // the scope, and nothing else runs to learn it. A local that takes its UDP route over reaches the host by it.
    let prefix = Command::new(program).args(["-c", &script("printf '%s\\0' \"$@\""), "ssh"]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()
        .filter(|output| output.status.success()).and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|words| words.split_terminator('\0').map(String::from).collect::<Vec<_>>());
    let executable = prefix.as_ref().and_then(|words| crate::launch::program(words.first()?).ok()?.to_str().map(String::from));
    let intended = |executable: &str| {
        let arguments = ["ssh".to_string()].into_iter().chain(prefix.iter().flatten().skip(1).cloned())
            .chain(options.iter().cloned()).chain([destination.clone()]).collect::<Vec<_>>();
        crate::ssh::invocation(executable, &arguments)
    };
    let resolve = |master: Option<&mut Process>| {
        let scope = if mosh.is_some() {
            // The ssh started while it runs (authenticating), then the master it went on as: "Master running (pid=N)".
            let (process, mut arguments) = mastering(master.map(|master| &mut master.0),
                || String::from_utf8(ask("check").ok()?.stderr).ok()?.split_once("pid=")?.1.split_once(')')?.0.parse().ok(),
                |pid| { let process = crate::process::identity(pid).ok()?; let arguments = crate::process::arguments(&process).ok()?; Some((process, arguments)) })?;
            let at = arguments.windows(control.len()).position(|words| words.iter().map(String::as_str).eq(control))?;
            arguments.drain(at..at + control.len());
            if !alive.is_empty() {
                let at = arguments.windows(alive.len()).rposition(|words| words.iter().map(String::as_str).eq(alive.iter().copied()))?;
                arguments.drain(at..at + alive.len());
            }
            let executable = process.executable.as_str();
            *arguments.first_mut()? = executable.to_string();
            crate::ssh::invocation(executable, &arguments)?
        } else {
            SshDestination { executable: executable.clone()?, ..intended("ssh")? }
        };
        let Some(text) = configured() else { return Some((scope, None, None)) };
        Some((crate::ssh::configuration(scope.clone(), &text), crate::parts::permission::consent(&scope, &text), Some(text)))
    };
    // A terminal's live local owner asks before even authenticating: only ssh -G has run at this point.
    let pane = || std::env::var_os("DISPATCH_SSH_STARTUP").is_some_and(|path| {
        let path = std::path::Path::new(&path);
        host::live(path) || path.parent().is_some_and(host::live)
    });
    let mut chosen = None;
    if mosh.is_none() && pane() && let Some((_, Some(consent), Some(approved))) = resolve(None) {
        // As upstream, the local helper can find the waiting launcher, but it does not
        // announce a resolved connecting host until a permitted authentication starts.
        let (mut asked, mut asked_at) = (None, None::<Instant>);
        let answer = loop {
            let mut fds=door.descriptors().into_iter().map(|(fd,r,w)|Ok((fd.host()?,r,w))).collect::<std::io::Result<Vec<_>>>()?;
            fds.push((notes.as_raw_fd(),true,false));
            let consent_left = asked_at.map(|at: Instant| crate::ssh::CONSENT.saturating_sub(at.elapsed()));
            if consent_left.is_some_and(|left| left.is_zero()) { drop((journal, door, directory, notes)); return Ok(Done::Exit(crate::ssh::unchosen(true))) }
            let ready = crate::io::wait_on(&fds, Some(consent_left.map_or(50, |left| left.as_millis().clamp(1, 1_000) as u64)));
            if ready.last().is_some_and(|r|r.0) { return Err(std::io::ErrorKind::Interrupted.into()); }
            let mut answer = None;
            for envelope in { let got = door.step(crate::io::ms(start), &ready[..ready.len() - 1]); if door.closed { return Err(std::io::ErrorKind::Interrupted.into()); } got } {
                match envelope {
                    Envelope::Result(r) if Some(r.call) == asked => answer = Some(r.outcome),
                    other => queued.push(other),
                }
            }
            if answer.is_some() { break answer }
            if door.parent.is_some() && asked.is_none() {
                asked = Some(door.ask::<commands::PermissionAsk>(&mut journal, crate::io::ms(start), PermissionRequest { scope: consent.clone(), parent: 0 }.encoded())?);
                asked_at = Some(Instant::now());
            }
            if door.parent.is_none() && asked.is_none() && !pane() { break None }
        };
        if let Some(answer) = answer {
            let choice = match answer { Outcome::Ok(bytes) => commands::PermissionAsk::read_result(&bytes), _ => None };
            match choice.as_ref().and_then(|choice| choice.capabilities.as_ref()) {
                Some(capabilities) if !capabilities.is_empty() => chosen = Some((consent, choice.expect("read above"), approved)),
                decision => {
                    let ordinary = decision.is_some();
                    drop((journal, door, directory, notes));
                    if !ordinary { return Ok(Done::Exit(crate::ssh::unchosen(false))) }
                    let mut command = Command::new(program);
                    command.args(&native[1..]).args(arguments);
                    return Ok(Done::Exec(command));
                }
            }
        }
    }
    // Consent's typed invocation and the private -N master may match different ssh_config rules. Refuse before
    // authenticating, keeping the user's original command plain; the approved snapshot survives the consent wait.
    let mut session_environment = std::collections::BTreeMap::new();
    let mut forward_agent = false;
    if mosh.is_none() {
        let approved = chosen.as_ref().map(|(_, _, text)| text.clone()).or_else(configured);
        let refusal = approved.as_deref().map_or_else(|| Some("its SSH configuration could not be read again".into()),
            |approved| crate::ssh::LoginKind::Initial.refusal(approved, generated(&[], false).as_deref()));
        if let Some(refusal) = refusal {
            eprintln!("Dispatch SSH integration unavailable ({}); opening plain SSH.", term::osc_text(&refusal));
            drop((journal, door, directory, notes));
            let mut command = Command::new(program);
            command.args(&native[1..]).args(arguments);
            return Ok(Done::Exec(command));
        }
        session_environment = crate::ssh::session_environment(approved.as_deref().unwrap_or_default(), std::env::vars_os()
            .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?))).collect());
        forward_agent = crate::ssh::forwards_agent(approved.as_deref().unwrap_or_default());
    }
    let retire=|retained:bool|->std::io::Result<()>{
    if path.with_file_name("master").exists() {
        // A socket its master no longer answers on (the check refused: its master killed, the socket left; this login's own
        // run directory, no other master's) or whose master's pid is gone has no owner to wait for: it is removed all the
        // same, else the next master would find it and not start ("ControlSocket … already exists, disabling multiplexing").
        let mut owner=if retained {
            let check=ask("check")?;
            let pid=String::from_utf8(check.stderr).ok().and_then(|s|s.split_once("pid=").and_then(|(_,s)|s.split_once(')')).and_then(|(s,_)|s.parse::<u32>().ok()));
            match pid.map(crate::process::identity) {
                Some(Ok(identity))=>Some(crate::process::observed::Exit::new(Default::default(),"ssh/retired-master".into(),identity)?),
                Some(Err(error)) if error.kind()!=std::io::ErrorKind::NotFound=>return Err(error),
                Some(Err(_))=>None,
                None if !check.status.success()=>None,
                None=>return Err(std::io::ErrorKind::InvalidData.into()),
            }
        }else{None};
        let _ = ask("exit");
        if let Some(owner)=&mut owner {
            for _ in 0.. {
                if owner.poll()?{break}
                let descriptor=owner.descriptor().ok_or(std::io::ErrorKind::NotConnected)?;
                crate::io::wait(&[(descriptor.host()?,false)],None);
            }
            owner.close()?;
        }
    }
    let _ = std::fs::remove_file(path.with_file_name("master"));
    Ok(())
    };
    // The carrier its route was on, as it said it last: a UDP login's Reconnect is its local's (parts/ssh/replace.rs),
    // the route this login takes over when it runs.
    let carried=std::cell::Cell::new(None);
    for _ in 0.. {
    if door.recovery.as_ref().is_some_and(|state|state.phase==view::Phase::Detached) {
    for _ in 0.. {
        let mut fds=door.descriptors().into_iter().map(|(fd,r,w)|Ok((fd.host()?,r,w))).collect::<std::io::Result<Vec<_>>>()?;
        fds.push((notes.as_raw_fd(),true,false));
        // Offline with no local to reconnect through it, it looks at its terminal's shell now and then: once that is gone
        // (this login reparented: its tab closed), nothing can reach it any more and it ends.
        let ready=crate::io::wait_on(&fds,door.parent.is_none().then_some(1000));
        if door.parent.is_none() && std::os::unix::process::parent_id()==1 {return Ok(Done::Exit(130))}
        queued.extend(door.step(crate::io::ms(start),&ready[..ready.len()-1]));
        // A detach of the login already offline (its local learning its route ended) is done at once.
        if let Some(recovery)=&mut door.recovery {
            for pending in std::mem::take(&mut recovery.detaches) {
                if pending.generation==door.generation && let Some(parent)=&mut door.parent {
                    parent.send(crate::io::ms(start),vec![Envelope::Result(messages::api::EnvelopeResult{route:0,call:pending.call.call,outcome:Outcome::Ok(Vec::new())})])?;
                }
            }
        }
        // Its local closed the offline login (or it was told to end): it ends as a cancelled login does.
        if door.closed || ready.last().is_some_and(|r|r.0){return Ok(Done::Exit(130))}
        if door.recovery.as_ref().is_some_and(|state|state.open.is_some()){break}
    }
    }
    let mut detached=false;
    let replacing=door.recovery.as_ref().and_then(|state|state.open.as_ref()).map(|pending|(pending.generation,pending.call.clone()));
    let taking=replacing.is_some() && carried.get()==Some(messages::api::HostTransport::UDP);
    let attempt=(||->std::io::Result<Option<i32>>{
    // A fast initial Mosh master can publish its socket before the loop sees an SSH image. Capture an independent
    // baseline now, only if the private recipe resolves the same configuration as the typed login.
    let before_spawn = (|| {
        if mosh.is_none() || replacing.is_some() { return None }
        let path = std::fs::canonicalize(executable.as_ref()?).ok()?;
        let invocation = intended(path.to_str()?)?;
        let configuration = initial_configuration.as_deref()?;
        let consent = crate::parts::permission::consent(&invocation, configuration)?;
        let actual = generated(&[], false);
        crate::ssh::LoginKind::Initial.refusal(configuration, actual.as_deref()).is_none().then_some(consent)
    })();
    let mut child = if let Some((generation,accepted))=&replacing {
        if let Some(state)=&mut door.recovery {state.phase=view::Phase::Authenticating;}
        let errors=named("errors");
        let authentication=(||->std::io::Result<()>{
        let params=messages::api::SshOpenParams::decode(&accepted.params).ok_or(std::io::ErrorKind::InvalidData)?;
        let login=crate::process::identity(pid)?;
        let (invocation,scope,approved)=resolve(None).and_then(|(invocation,scope,text)|Some((invocation,scope?,text?))).ok_or(std::io::ErrorKind::PermissionDenied)?;
        let expected:Vec<_>=std::iter::once(invocation.executable).chain(invocation.options).collect();
        let automatic:Vec<_>=expected.iter().take(1).cloned().chain(["-o","BatchMode=yes","-o","ConnectTimeout=10"].map(String::from)).chain(expected.iter().skip(1).cloned()).collect();
        let messages::api::SshTransport::Openssh(transport)=&params.transport else{return Err(std::io::ErrorKind::PermissionDenied.into())};
        let policy=if transport.command.is_empty()||transport.command==expected {&[][..]}
            else if transport.command==automatic {&["-o","BatchMode=yes","-o","ConnectTimeout=10"][..]}
            else {return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied,"the retained SSH command changed"))};
        // Automatic reconnect's login (upstream authenticateSilently): BatchMode, so nothing asks on its terminal; within
        // 30 s, its stderr read to tell OpenSSH refusing it from a host not reached. A person's login: 120 s, unread.
        let silent=!policy.is_empty();
        let bound=if silent {30_000} else {120_000};
        let capabilities=params.permission.as_ref().and_then(|p|p.capabilities.as_ref()).ok_or(std::io::ErrorKind::Interrupted)?;
        let grants=std::rc::Rc::new(std::cell::RefCell::new(Some(capabilities.iter().cloned().collect())));
        if params.launcher.as_ref()!=Some(&login) || params.destination!=destination || params.scope.as_ref()!=Some(&scope)
            || !crate::parts::permission::permits(&grants,messages::api::permission_capability_names::SHELL_LIFECYCLE) {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied,"the retained SSH owner or consent changed"))
        }
        chosen=Some((scope,params.permission.unwrap(),approved.clone()));
        // Its local authenticated and opened the route; this login takes it over (greet).
        if taking {return Ok(())}
        let kind = if silent { crate::ssh::LoginKind::SilentReconnect } else { crate::ssh::LoginKind::Reconnect };
        if let Some(refusal) = kind.refusal(&approved, generated(policy, true).as_deref()) {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied,
                format!("Dispatch cannot reconnect this connection: {refusal}. Open a new connection.")))
        }
        // The original command recipe runs in a real local Native terminal owned by this
        // accepted open. Its UI uses ordinary Pty commands; no SSH prompt text is parsed.
        let mut recipe=native.clone();recipe[2]=exec(policy);
        let words=recipe.into_iter().chain(control.map(String::from)).chain(["-f".into()]).chain(options.iter().cloned()).chain(alive.iter().map(|word| word.to_string())).chain([destination.clone()]);
        let command=words.map(|word|bootstrap::quote(&word)).collect::<Vec<_>>().join(" ");
        let command=if silent {format!("{command} 2>{}",bootstrap::quote(&errors))} else {command};
        let check=native.iter().cloned().chain(["-F".into(),"/dev/null".into(),"-S".into(),master.clone(),"-O".into(),"check".into(),destination.clone()])
            .map(|word|bootstrap::quote(&word)).collect::<Vec<_>>().join(" ");
        // The Native session leader must stay alive across OpenSSH's daemon fork.
        // Only the real master reply completes this command; exiting at the fork
        // would deliver SIGHUP to its not-yet-detached child.
        // Its SendEnv values reach ssh from a private file the script reads first, never from any process's arguments.
        let environment=crate::ssh::environment_file(&named("environment"),&session_environment)?;
        let command=format!("/bin/sh -c {}",bootstrap::quote(&format!("{environment}{command}\nstatus=$?\nif [ \"$status\" -ne 0 ]; then exit \"$status\"; fi\n{check}")));
        let request=|door:&mut view::Door,journal:&mut view::journal::Journal,part:u16,id:u16,params:Vec<u8>|->std::io::Result<u64>{
            if door.generation!=*generation || (part,id)!=(commands::MuxKill::PART,commands::MuxKill::ID) && !door.recovery.as_ref().is_some_and(|state|state.open.as_ref().is_some_and(|p|p.generation==*generation&&p.call.call==accepted.call)) {
                return Err(std::io::ErrorKind::Interrupted.into())
            }
            door.serial=door.serial.checked_add(1).expect("authentication calls exhausted");
            let call=door.serial;
            let envelope=Envelope::Call(messages::api::EnvelopeCall{route:0,call,part,command:id,params});
            journal.frames("link",false,std::slice::from_ref(&envelope))?;
            door.parent.as_mut().ok_or(std::io::ErrorKind::NotConnected)?.send(crate::io::ms(start),vec![envelope])?;
            Ok(call)
        };
        let create=request(&mut door,&mut journal,commands::MuxCreate::PART,commands::MuxCreate::ID,messages::api::MuxCreateParams{
            parent:0,axis:None,directory:std::env::current_dir().ok().map(|path|path.as_os_str().as_encoded_bytes().to_vec()),command:Some(command),wait:true,login:None,detached:true,environment:None,
        }.encoded())?;
        let (mut pane,mut view,mut retiring,mut failure)=(None,None,None,None);
        let authentication=Instant::now();
        let mut joined=false;
        for _ in 0.. {
            let now=crate::io::ms(authentication);
            if now>=bound {failure.get_or_insert_with(||if silent {std::io::Error::new(std::io::ErrorKind::HostUnreachable,"unreachable: SSH command cancelled or timed out.")}
                else {std::io::Error::new(std::io::ErrorKind::TimedOut,"SSH authentication timed out")});}
            if failure.is_some() && retiring.is_none() && let Some(pane)=pane {
                retiring=Some(request(&mut door,&mut journal,commands::MuxKill::PART,commands::MuxKill::ID,messages::api::MuxKillParams{node:pane}.encoded())?);
            }
            let mut fds=door.descriptors().into_iter().map(|(fd,r,w)|Ok((fd.host()?,r,w))).collect::<std::io::Result<Vec<_>>>()?;
            fds.push((notes.as_raw_fd(),true,false));
            let wait=if retiring.is_some(){None}else{Some(bound.saturating_sub(now))};
            let ready=crate::io::wait_on(&fds,wait);
            let got=door.step(crate::io::ms(start),&ready[..ready.len()-1]);
            
            if door.generation!=*generation || door.parent.is_none(){return Err(std::io::ErrorKind::Interrupted.into())}
            // The local helper joins its Native auth owner before sending final Close.
            // Once Close is observed, no further request may be sent on that control.
            if door.closed {return Err(std::io::ErrorKind::Interrupted.into())}
            if ready.last().is_some_and(|r|r.0)
                || !door.recovery.as_ref().is_some_and(|state|state.open.as_ref().is_some_and(|p|p.generation==*generation&&p.call.call==accepted.call)) {
                failure.get_or_insert_with(||std::io::Error::from(std::io::ErrorKind::Interrupted));
            }
            for envelope in got {
                match authentication_heard(envelope,create,view,retiring) {
                    Authentication::Created(Outcome::Ok(bytes))=>{
                        let created=commands::MuxCreate::read_result(&bytes).ok_or(std::io::ErrorKind::InvalidData)?;
                        pane=Some(created.pane);
                        if failure.is_none(){view=Some(request(&mut door,&mut journal,commands::PtyOpen::PART,commands::PtyOpen::ID,messages::api::PtyOpenParams{object:view::FIRST,pane:created.pane,grid:None,above:None}.encoded())?);}
                    },
                    Authentication::Created(outcome)=>return Err(std::io::Error::other(format!("SSH authentication terminal failed: {outcome:?}"))),
                    Authentication::Retired(outcome)=>{
                        if !matches!(outcome,Outcome::Ok(_)){return Err(std::io::Error::other("SSH authentication retirement failed"))}
                        if let Some(error)=failure.take(){return Err(error)}
                        joined=true;
                    },
                    Authentication::Viewed(outcome)=>if !matches!(outcome,Outcome::Ok(_)){failure.get_or_insert_with(||std::io::Error::other("SSH authentication view failed"));},
                    Authentication::Ended(status)=>{
                        if status!=Some(0){failure.get_or_insert_with(||if silent {crate::ssh::failure(&std::fs::read(&errors).unwrap_or_default(),&destination)}
                            else {std::io::Error::new(std::io::ErrorKind::PermissionDenied,crate::ssh::exited(status))});}
                        if failure.is_none() && retiring.is_none() && let Some(pane)=pane {
                            retiring=Some(request(&mut door,&mut journal,commands::MuxKill::PART,commands::MuxKill::ID,messages::api::MuxKillParams{node:pane}.encoded())?);
                        }
                    },
                    Authentication::Dropped=>{},
                    Authentication::Host(other)=>queued.push(other),
                }
            }
            if joined {break}
            if failure.is_some() && retiring.is_none() && let Some(pane)=pane {
                retiring=Some(request(&mut door,&mut journal,commands::MuxKill::PART,commands::MuxKill::ID,messages::api::MuxKillParams{node:pane}.encoded())?);
            }
        }
        Ok(())
        })();
        let _=std::fs::remove_file(&errors);
        authentication?;
        None
    } else {Some(Process(Command::new(program).args(&native[1..]).args(control).args(&options).args(alive).arg(&destination).spawn()?, None))};
    let code = |status: std::process::ExitStatus| status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(1));
    let stop = crate::ssh::Stop(vec![notes.try_clone()?]);
    let admitted=|door:&view::Door| !door.closed && replacing.as_ref().is_none_or(|(generation,accepted)|door.generation==*generation && door.parent.is_some() && door.recovery.as_ref().is_some_and(|state|state.open.as_ref().is_some_and(|p|p.generation==*generation&&p.call.call==accepted.call)));
    let result = (|| -> std::io::Result<i32> {
        let mut child = child.as_mut();
        // Capture the resolved identity while authentication is pending (a local hears it: connecting again), then check
        // it again after authentication. A person's authentication/consent wait is never a stalled bootstrap.
        let mut scoped = None;
        for _ in 0.. {
            if scoped.is_none() {
                scoped = resolve(child.as_deref_mut());
                if let Some((scope, _, _)) = &scoped { door.say(&mut journal, crate::io::ms(start), &connecting(scope.clone()))?; }
            }
            let (code, why) = match (child.as_deref_mut().map(|child|child.0.try_wait()).transpose()?.flatten(), interop::sys::caught(&notes).first(), path.with_file_name("master").exists()) {
                // Its socket: authenticated (the ssh started ends there, its master going on in the background); a route
                // its local opened has its local's master.
                (_, None, true) => break,
                (_, None, false) if taking => break,
                (Some(status), _, _) => (code(status), format!("ssh exited with status {}", code(status))),
                (None, Some(signal), _) => (128 + signal, format!("signal {signal}")),
                (None, None, false) => {
                    let mut fds=door.descriptors().into_iter().map(|(fd,r,w)|Ok((fd.host()?,r,w))).collect::<std::io::Result<Vec<_>>>()?;
                    let ready = stop.wait_on(&fds, Some(50))?;
                    queued.extend({ let got = door.step(crate::io::ms(start), &ready); if !admitted(&door) { return Err(std::io::ErrorKind::Interrupted.into()); } got });
                    continue;
                }
            };
            door.say(&mut journal, crate::io::ms(start), &ended(why))?;
            return Ok(code);
        }
        let consent = check_login_scope(scoped.map(|(_, consent, _)| consent), || before_spawn,
            resolve(child.as_deref_mut()).and_then(|(_, scope, _)| scope))?;
        let prefix = native.iter().cloned().chain(crate::ssh::channel_arguments(&master, &session_environment)).collect();
        let mut params = SshOpenParams { destination: destination.clone(), transport: SshTransport::Openssh(SshTransportOpenssh { command: prefix }), server:server.clone(), payload: Vec::new(), pipe: Some(pipe), permission: None, scope: consent , client: None, plain: false, launcher:None };
        let transport = (provider.open)(&params, crate::ssh::Ask::default())?;
        // Probe before consent or automatic payload installation. Absence means stock mosh.
        let existing = if mosh.is_some() {
            let probe = r#"helper=$(command -v dispatch-helper 2>/dev/null)
if [ -n "$helper" ] && [ -x "$helper" ]; then
    printf 'DISPATCH_HELPER=%s\n' "$helper"
else
    for helper in "$HOME"/.dispatch/bin/versions/*/dispatch-helper; do
        if [ -x "$helper" ]; then printf 'DISPATCH_HELPER=%s\n' "$helper"; break; fi
    done
fi
exit 0
"#;
            let (said, state) = bootstrap::run(&*transport, probe, &[], &stop)?;
            if state.exit != Some(crate::ssh::Exit::Status(0)) { return Err(std::io::Error::other(format!("helper probe failed: {}", term::osc_text(&String::from_utf8_lossy(&state.stderr))))); }
            let helper = String::from_utf8_lossy(&said).lines().find_map(|line| line.strip_prefix("DISPATCH_HELPER=")).map(String::from);
            helper
        } else { None };
        // UDP is the default carrier after integration is approved. Starting or installing the helper still
        // uses the same feature consent as upstream; no local owner yet leaves the ordinary login running.
        let ordinary = || -> std::io::Result<Process> {
            let mut command = Command::new(if mosh.is_some() { "mosh" } else { program });
            if mosh.is_some() { command.args(args); } else { command.args(&native[1..]).args(["-S", &master, "-oControlMaster=no"]).args(arguments); }
            let lent = interop::sys::Foreground::lend(&mut command, 0);
            Ok(Process(command.spawn()?, lent))
        };
        let Some(scope) = params.scope.clone() else { return Ok(code(ordinary()?.0.wait()?)) };
        let (mut plain, mut asked, mut asked_at) = (None::<Process>, None, None::<Instant>);
        let choice = if let Some((scope, choice, _)) = chosen.take() {
            if params.scope.as_ref() != Some(&scope) { return Err(std::io::Error::other("The SSH account or configuration changed during authentication")) }
            choice
        } else { loop {
            // A terminal's live local owner is waited for, as before authenticating (ssh): stock mosh starts first only
            // without one (mosh's scope is its master's, known only once it runs).
            let waiting = plain.is_none() && door.parent.is_none() && pane();
            let mut fds=door.descriptors().into_iter().map(|(fd,r,w)|Ok((fd.host()?,r,w))).collect::<std::io::Result<Vec<_>>>()?;
            let consent = asked_at.map(|at: Instant| crate::ssh::CONSENT.saturating_sub(at.elapsed()));
            if plain.is_none() && consent.is_some_and(|left| left.is_zero()) { return Ok(crate::ssh::unchosen(true)) }
            let ready = match stop.wait_on(&fds, if plain.is_some() || waiting { Some(50) } else if let Some(left) = consent { Some(left.as_millis().clamp(1, 1_000) as u64) } else { Some(0) }) {
                // A signal to the login while its ordinary session (stock ssh or mosh) runs is that session's: passed on,
                // and the login ends with the session's status (`code`: a signal's as 128 + it). Before, the login ended
                // "cancelled" and left the session running.
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted && let Some(child) = &mut plain => {
                    for signal in interop::sys::caught(&notes) { crate::ssh::signal(child.0.id(), signal)?; }
                    let status = child.0.wait()?;
                    drop(std::mem::take(&mut door));
                    return Ok(code(status));
                }
                ready => ready?,
            };
            let mut answer = None;
            for envelope in { let got = door.step(crate::io::ms(start), &ready); if !admitted(&door) { return Err(std::io::ErrorKind::Interrupted.into()); } got } {
                match envelope {
                    Envelope::Result(r) if Some(r.call) == asked => answer = Some(r.outcome),
                    other => queued.push(other),
                }
            }
            if let Some(outcome) = answer {
                let choice = match outcome { Outcome::Ok(bytes) => commands::PermissionAsk::read_result(&bytes), _ => None };
                if choice.as_ref().and_then(|c| c.capabilities.as_ref()).is_some_and(|c| !c.is_empty()) { break choice.expect("read above") }
                if choice.as_ref().and_then(|c| c.capabilities.as_ref()).is_none() && plain.is_none() { return Ok(crate::ssh::unchosen(false)) }
                drop(std::mem::take(&mut door));
                return Ok(code(match plain { Some(mut child) => child.0.wait()?, None => ordinary()?.0.wait()? }));
            }
            if let Some(child) = &mut plain && let Some(status) = child.0.try_wait()? { return Ok(code(status)) }
            match (&door.parent, asked, &plain) {
                (Some(_), None, _) => {
                    asked = Some(door.ask::<commands::PermissionAsk>(&mut journal, crate::io::ms(start), PermissionRequest { scope: scope.clone(), parent: 0 }.encoded())?);
                    asked_at = Some(Instant::now());
                }
                (None, _, None) if !waiting => plain = Some(ordinary()?),
                _ => {}
            }
        } };
        if let Some(mut child) = plain { crate::ssh::signal(child.0.id(), 15)?; child.0.wait()?; }
        params.permission = Some(choice);
        if resolve(child.as_deref_mut()).and_then(|(_, scope, _)| scope) != params.scope { return Err(std::io::Error::other("The SSH account or configuration changed during consent")); }
        if params.server.is_none() { params.payload = crate::startup::payloads(&std::env::current_exe()?)?; }
        if params.payload.is_empty() && params.server.is_none() { params.server = existing.map(|path| bootstrap::quote(&path)); }
        let mut environment = vec![(surface::HEARTBEAT, "1")];
        let prediction = mosh.as_ref().and_then(|p| p.options.get("predict").cloned()).or_else(|| std::env::var(host::PREDICT).ok());
        if let Some(value) = prediction.as_deref().filter(|value| *value == "never") { environment.push((host::PREDICT, value)); }
        if let Some(mosh) = &mosh {
            if let Some(port) = mosh.options.get("port") { environment.push((host::PORT, port)); }
            environment.push((host::BIND, mosh.options.get("bind-server").map(String::as_str).unwrap_or("ssh")));
        }
        // What its wrapper (`native`, /bin/sh -c 'exec …') runs: the program its prefix names, as `exec` resolves it (its
        // scope's executable; mosh's, the master's): the opening is marked as this helper's own (permission/ssh.rs
        // `wrapping`), never an app's command, which is held to its scope as it is.
        let invocation = vec![if mosh.is_some() { scope.executable.clone() } else { executable.clone().unwrap_or_else(|| scope.executable.clone()) }];
        // A failed bootstrap leaves the authenticated master available for the original SSH command. Both starts share
        // the first's setup deadline (bootstrap.rs `start`), its greeting included, as upstream's setup attempt did.
        let setup = std::cell::Cell::new(None);
        let mut greet = || {
            // The route its local opened for it: a fresh epoch of that UDP session, asked through its Door (its local sends it
            // to the route's host), from where its own ssh reaches the host; then greeted as a replacement is.
            let (remote, took, capabilities, by) = if taking {
                let asked=door.ask::<commands::UdpOpen>(&mut journal,crate::io::ms(start),messages::api::UdpOpenParams{client:params.client.clone(), ..Default::default() }.encoded())?;
                let outcome=(||->std::io::Result<Outcome>{for _ in 0..{
                    let mut fds=door.descriptors().into_iter().map(|(fd,r,w)|Ok((fd.host()?,r,w))).collect::<std::io::Result<Vec<_>>>()?;
                    fds.push((notes.as_raw_fd(),true,false));
                    let ready=crate::io::wait_on(&fds,None);
                    let mut outcome=None;
                    for envelope in door.step(crate::io::ms(start),&ready[..ready.len()-1]) {
                        match envelope { Envelope::Result(r) if r.call==asked=>outcome=Some(r.outcome), other=>queued.push(other) }
                    }
                    if !admitted(&door) || ready.last().is_some_and(|r|r.0) {return Err(std::io::ErrorKind::Interrupted.into())}
                    if let Some(outcome)=outcome {return Ok(outcome)}
                }unreachable!("a takeover's udp.open ended")})()?;
                let server=match outcome {Outcome::Ok(bytes)=>commands::UdpOpen::read_result(&bytes).ok_or(std::io::ErrorKind::InvalidData)?,Outcome::Error(why)=>return Ok(Err(std::io::Error::other(why))),_=>return Err(std::io::ErrorKind::InvalidData.into())};
                let peer=crate::ssh::peer(&[&native[..],&options[..]].concat(),&params.destination).map_err(std::io::Error::other)?;
                let capabilities=params.permission.as_ref().and_then(|p|p.capabilities.clone()).unwrap_or_default();
                (relay::Remote::Udp(relay::connect(&server,peer)?),0,capabilities,Instant::now()+crate::ssh::QUIET)
            } else {
            let started=if let Some((generation,accepted))=&replacing {
                // Replacement bootstrap belongs to this accepted parent/open.
                let (owner,ends)=std::os::unix::net::UnixStream::pair()?;
                let (send,receive)=std::sync::mpsc::channel();
                let workerparams=params.clone();let provider=provider.clone();let signal=notes.try_clone()?;let invocation=invocation.clone();
                let env=environment.iter().map(|(k,v)|(k.to_string(),v.to_string())).collect::<Vec<_>>();
                let by=setup.get();
                let mut worker=crate::parts::SshTask::start("ssh.replacement",move||{
                    let env=env.iter().map(|(k,v)|(k.as_str(),v.as_str())).collect::<Vec<_>>();
                    let stop=crate::ssh::Stop(vec![signal,ends.into()]);
                    let result=crate::parts::permission::ssh::wrapping(invocation,||crate::parts::permission::ssh::start(&workerparams,crate::ssh::Ask::default(),provider,&env,&stop,by,Some("login")));
                    let _=send.send(result);Ok(())
                })?;
                let waiting=(||->std::io::Result<crate::parts::permission::ssh::Host>{for _ in 0..{
                    let mut fds=door.descriptors().into_iter().map(|(fd,r,w)|Ok((fd.host()?,r,w))).collect::<std::io::Result<Vec<_>>>()?;
                    fds.push((worker.ended.as_raw_fd(),true,false));fds.push((notes.as_raw_fd(),true,false));
                    let ready=crate::io::wait_on(&fds,None);
                    queued.extend(door.step(crate::io::ms(start),&ready[..ready.len()-2]));
                    
                    if door.closed || ready[ready.len()-1].0 || door.generation!=*generation
                        || !door.recovery.as_ref().is_some_and(|state|state.open.as_ref().is_some_and(|p|p.generation==*generation&&p.call.call==accepted.call)) {return Err(std::io::ErrorKind::Interrupted.into())}
                    if ready[ready.len()-2].0{return receive.recv().map_err(|_|std::io::Error::other("SSH bootstrap worker ended without its result"))?}
                }unreachable!("accepted bootstrap ended")})();
                drop(owner);
                let joined=worker.thread.take().expect("accepted bootstrap owns its worker").join().map_err(|_|std::io::Error::other("SSH bootstrap worker failed"))?;
                joined?;waiting
            }else{crate::parts::permission::ssh::wrapping(invocation.clone(),||crate::parts::permission::ssh::start(&params,crate::ssh::Ask::default(),provider.clone(),&environment,&stop,setup.get(),Some("login")))};
            // Only a failed bootstrap falls back. Authorization errors remain errors of the helper session.
            match started {
                Ok(crate::parts::permission::ssh::Host::Helper(channel, took, capabilities, by)) => (relay::Remote::new(channel)?, took, capabilities, by),
                Ok(crate::parts::permission::ssh::Host::Ordinary(_, Some(why))) => return Ok(Err(std::io::Error::other(why))),
                Ok(crate::parts::permission::ssh::Host::Ordinary(_, None)) => return Err(std::io::Error::other("the helper protocol was disabled")),
                Err(error) if error.kind() != std::io::ErrorKind::Interrupted => return Ok(Err(error)),
                Err(error) => return Err(error),
            }
            };
            setup.set(Some(by));
            let mut remote = remote;
            let granted = Instant::now();
            let limit = by.saturating_duration_since(granted).as_millis() as u64;
            let authorized=if let Some((generation,accepted))=&replacing {
                let mut preflight=crate::parts::permission::ssh::Preflight::new(capabilities.clone());remote.ask(0)?;
                let mut permitted=false;
                (||->std::io::Result<()>{for _ in 0..{
                    let mut fds=remote.descriptors().into_iter().map(|(fd,r,w)|Ok((fd.host()?,r,w))).collect::<std::io::Result<Vec<_>>>()?;
                    let count=fds.len();fds.extend(door.descriptors().into_iter().map(|(fd,r,w)|Ok((fd.host()?,r,w))).collect::<std::io::Result<Vec<_>>>()?);fds.push((notes.as_raw_fd(),true,false));
                    let now=crate::io::ms(granted);let ready=crate::io::wait_on(&fds,Some(remote.deadline(now).unwrap_or(now+50).min(limit).saturating_sub(now)));
                    queued.extend(door.step(crate::io::ms(start),&ready[count..ready.len()-1]));
                    if door.closed || ready.last().is_some_and(|r|r.0) || door.generation!=*generation
                        || !door.recovery.as_ref().is_some_and(|state|state.open.as_ref().is_some_and(|p|p.generation==*generation&&p.call.call==accepted.call)){return Err(std::io::ErrorKind::Interrupted.into())}
                    let now=crate::io::ms(granted);
                    if now>=limit{return Err(std::io::Error::new(std::io::ErrorKind::TimedOut,bootstrap::late(0,limit)))}
                    for envelope in remote.receive(now,&ready[..count])?.ok_or(std::io::ErrorKind::UnexpectedEof)? {
                        if let Envelope::Result(result)=envelope && preflight.heard(result,&mut remote,now)?.is_some(){permitted=true;}
                    }
                    // A queued master notice may follow the prioritized call or its result. Both it and the host's
                    // grant belong to this setup, under the same accepted parent and existing deadline.
                    if permitted && (!taking || !forward_agent || door.recovery.as_ref().is_some_and(|r|r.master.is_some())) {return Ok(())}
                    remote.send(now,Vec::new())?;
                }unreachable!("accepted authorization ended")})()
            }else{crate::parts::permission::ssh::authorize(&mut remote,capabilities.clone(),&stop,by).map(drop)};
            if let Err(error) = authorized {
                // Not greeted within what was left of the setup's time (upstream's greet: SSHTimeout), or ended before it
                // greeted: why, from how its ssh ended (bootstrap.rs `stopped`); UnexpectedEof when another start may
                // pass. Each is a failed bootstrap: the ordinary session follows.
                if error.kind() == std::io::ErrorKind::TimedOut { return Ok(Err(error)); }
                if error.kind() != std::io::ErrorKind::UnexpectedEof { return Err(error); }
                let (why, again) = remote.ended(&stop).map_or_else(|| ("the helper stopped before it answered".into(), true), |state| bootstrap::stopped(&state));
                return Ok(Err(if again { std::io::Error::new(std::io::ErrorKind::UnexpectedEof, why) } else { std::io::Error::other(why) }));
            }
            Ok(Ok((remote, took.saturating_add(granted.elapsed().as_millis().try_into().unwrap_or(u64::MAX)), capabilities)))
        };
        // A helper that ended before it greeted is started once more unless how it ended says another start fails too
        // (126, 127, a setup reason), as the app's bootstrap did (upstream df50934: "other exits are retried once as
        // before"), and as the local's ssh.open does, while the setup's deadline has time left (upstream's setup attempt).
        let greeted = match greet() {
            Err(error) | Ok(Err(error)) if error.kind() == std::io::ErrorKind::UnexpectedEof && setup.get().is_none_or(|by| Instant::now() < by) => greet(),
            greeted => greeted,
        };
        let (remote, took, capabilities) = match greeted? {
            // A replacement's failed bootstrap fails its accepted open, the retained launcher kept for another attempt:
            // upstream's recovery released its launcher only once the replacement greeted (SSHCoordinator.recover's
            // `prepare`), so automatic reconnect could try a slow link's again.
            Err(error) if replacing.is_some() => return Err(error),
            Err(error) => {
                // The host stays on ssh's channel, its plain shell: an error when UDP is required.
                relay::Mode::get()?.fallback(&error.to_string())?;
                note!("Dispatch SSH integration unavailable ({}); opening the remote shell.\r", term::osc_text(&error.to_string()));
                door.say(&mut journal, crate::io::ms(start), &ended(error.to_string()))?;
                drop(std::mem::take(&mut door));
                return Ok(code(ordinary()?.0.wait()?));
            }
            Ok(greeted) => greeted,
        };
        // Its exec rides the master (ProxyCommand=false there only forbids a second connection), so the host is where
        // the master's own configuration reaches it, not where the exec's would.
        let peer = crate::ssh::peer(&[&native[..], &options[..]].concat(), &params.destination);
        let mut client = view::Client { remote, start, serial: view::CALLS, pty: None, mux: None,
            journal: std::mem::take(&mut journal), owed: Default::default(), door: std::mem::take(&mut door) };
        let mut adopted = false;
        let result = (|| -> std::io::Result<i32> {
            let mut agent = if forward_agent {
                // The greeting waited for this setup's master notice; never use the offline master's path.
                let channel_master = if taking { client.door.recovery.as_ref().and_then(|r| r.master.clone())
                    .ok_or_else(|| std::io::Error::other("the retained SSH login did not name its replacement master"))? }
                    else { master.clone() };
                let prefix = native.iter().cloned().chain(["-A".into()]).chain(crate::ssh::channel_arguments(&channel_master, &session_environment)).collect();
                let agent = crate::ssh::forwarded_agent(prefix, params.destination.clone(), &stop)?;
                let fds = client.door.descriptors().into_iter().map(|(fd, r, w)| Ok((fd.host()?, r, w))).collect::<std::io::Result<Vec<_>>>()?;
                let ready = crate::io::wait_on(&fds, Some(0));
                let got = client.door.step(crate::io::ms(start), &ready);
                if !admitted(&client.door) { return Err(std::io::ErrorKind::Interrupted.into()); }
                client.door.held.get_or_insert_default().extend(got);
                agent
            } else { None };
            let mut reason = None;
            let trying = if client.remote.transport() == Some(messages::api::HostTransport::UDP) { Err(None) } else { client.trying(took, crate::parts::permission::pipe(&capabilities, params.pipe), peer)? };
            let trying = if let Some(port) = mosh.as_ref().and_then(|m| m.options.get("port")) {
                let ports = crate::udp::bind::ports(port)?;
                trying.map(|attempt| attempt.ports(ports))
            } else { trying };
            match trying {
                Err(why) => reason = why,
                Ok(mut trying) => for _ in 0.. {
                    let mut fds=client.remote.descriptors().into_iter().map(|(fd,r,w)|Ok((fd.host()?,r,w))).collect::<std::io::Result<Vec<_>>>()?;
                    let count = fds.len();
                    fds.extend(trying.descriptors().into_iter().map(|(fd,r,w)|Ok((fd.host()?,r,w))).collect::<std::io::Result<Vec<_>>>()?);
                    let tried = fds.len();
                    fds.extend(client.door.descriptors().into_iter().map(|(fd,r,w)|Ok((fd.host()?,r,w))).collect::<std::io::Result<Vec<_>>>()?);
                    let now = crate::io::ms(start);
                    let until = client.remote.deadline(now).unwrap_or(u64::MAX).min(trying.deadline(now));
                    let ready = stop.wait_on(&fds, Some(until.saturating_sub(now)))?;
                    let now = crate::io::ms(start);
                    queued.extend({ let got = client.door.step(now, &ready[tried..]); if !admitted(&client.door) { return Err(std::io::ErrorKind::Interrupted.into()); } got });
                    let got = client.observed().receive(now, &ready[..count])?.ok_or(std::io::ErrorKind::UnexpectedEof)?;
                    for e in got { if let Envelope::Result(r) = e && r.call == relay::OWN { trying.answer(&r, now); } }
                    trying.step(now, &ready[count..tried]);
                    match trying.settle(&mut client.observed(), now)? {
                        std::ops::ControlFlow::Continue(next) => trying = next,
                        std::ops::ControlFlow::Break((stream, why)) => {
                            if let Some(stream) = stream {
                                client.remote.udp(stream)?;
                                crate::parts::permission::ssh::authorize(&mut client.remote, capabilities.clone(), &stop, Instant::now() + crate::ssh::QUIET)?;
                                if !forward_agent { let _ = ask("exit"); }
                            }
                            reason = why;
                            break;
                        }
                    }
                },
            }
            // Its local gets its route and the app's first calls go; the pane is the host's shell either way.
            let transport = client.remote.transport().expect("the launcher owns its carrier");
            carried.set(Some(transport));
            // Its master (ssh's; mosh's is only its consent's) on ssh's channel: the connection a viewer drives with
            // `ssh -S .. -O`, as the old launcher's request named it (SSHLaunchRequest.master). Over UDP it ended (above).
            let opened = SshOpened { route: 0, destination: params.destination.clone(), pid, host: None, transport, reason, scope: params.scope.clone(), terminal: None,
                master: (mosh.is_none() && transport == messages::api::HostTransport::SSH).then(|| master.clone()), hidden: None, launcher: None, shell: None };
            client.door.say(&mut client.journal, crate::io::ms(start), &Notify::Ssh(notify::Ssh::Opened(opened.clone())))?;
            if replacing.is_some(){
                let (ready,held):(Vec<_>,Vec<_>)=queued.drain(..).partition(|e|matches!(e,Envelope::Call(c)if(c.part,c.command)==(commands::SshHost::PART,commands::SshHost::ID)));
                if !ready.is_empty(){client.observed().send(crate::io::ms(start),ready)?;}
                queued=held;
            }
            client.door.held = Some(std::mem::take(&mut queued));
            let gone = SshOpened { terminal: None, ..opened.clone() };
            let environment = agent.as_ref().map(|(_, path)| vec![format!("SSH_AUTH_SOCK={path}")]);
            let terminal = if let Some(mosh)=mosh.as_ref().filter(|_|transport==messages::api::HostTransport::SSH){
                view::mosh::terminal(&mut client,command.clone(),environment,opened,mosh,crate::ssh::peer(&[&native[..],&options[..]].concat(),&params.destination).map_err(std::io::Error::other)?)
            }else{view::terminal(&mut client,command.clone(),environment,opened)}.or_else(|error| lost(&mut client, error))?;
            drop(agent.take());
            match terminal {
                // Its UDP session outlives it (spec udp.open): its local (one that holds the route: Door `relays`) hears
                // the terminal is gone and takes the route over through this Door (its udp.open in this login's
                // namespace: same server, a fresh epoch).
                view::Disposition::Exited(status)=>{
                    // The helper's terminal replaced OpenSSH's interactive channel, so OpenSSH cannot report
                    // its normal close. Match that channel's notice, using this invocation's resolved config.
                    if mosh.is_none() && let Some(notice) = initial_configuration.as_deref().and_then(crate::ssh::closed_notice) {
                        use std::io::Write;
                        // Its terminal may be gone (the pane was closed): nobody reads the notice then, and the
                        // launcher goes on, to hand its route over below.
                        let _ = std::io::stderr().write_all(notice.as_bytes());
                    }
                    if transport==messages::api::HostTransport::UDP && client.door.parent.is_some() && client.door.relays {
                        client.door.say(&mut client.journal, crate::io::ms(start), &Notify::Ssh(notify::Ssh::Opened(gone)))?;
                        adopted=view::linger(&mut client,&notes)?;
                    }
                    Ok(status)
                },
                view::Disposition::Detached=>{detached=true;Ok(0)},
            }
        })();
        if let Err(error) = &result && replacing.is_none() { client.door.say(&mut client.journal, crate::io::ms(start), &ended(error.to_string()))?; }
        // A local that took the route over owns the session now: the login lets its stream go without a bye.
        let closed = if adopted { Ok(()) } else { client.remote.close(crate::io::ms(start)).and_then(|action|action.map_or(Ok(()),|action|action())) };
        journal=std::mem::take(&mut client.journal);
        door=std::mem::take(&mut client.door);
        settle(result, closed, detached)
    })();
    // Ended before its client took the journal and the door over: why (nothing to say once it did).
    if let Err(error) = &result && replacing.is_none() { let _ = door.say(&mut journal, crate::io::ms(start), &ended(error.to_string())); }
    drop(child);
    settle(result, retire(detached||replacing.is_some()), detached).map(|code|(!detached).then_some(code))
    })();
    match attempt {
        Ok(Some(code))=>return Ok(Done::Exit(code)),
        Ok(None)=>{},
        Err(error) if replacing.is_some()=>{
            // This accepted attempt owns authentication, bootstrap and its carrier. Failure
            // retires those resources; it does not consume the retained original launcher.
            let failure=retire(true).err();
            if failure.is_some(){door.closed=true;}
            let error=failure.unwrap_or(error);
            if let Some(state)=&mut door.recovery {state.phase=view::Phase::Detached;state.open=None;}
            if let Some((generation,accepted))=&replacing && door.generation==*generation && !door.closed
                && let Some(parent)=&mut door.parent {
                parent.send(crate::io::ms(start),vec![Envelope::Result(messages::api::EnvelopeResult{route:0,call:accepted.call,outcome:Outcome::Error(error.to_string())})])?;
            }
            continue;
        },
        Err(error)=>return Err(error),
    }
    // The old remote/server/capture and master have joined. Only the login's terminal and Door remain.
    if let Some(recovery)=&mut door.recovery {
        recovery.phase=view::Phase::Detached;
        recovery.open=None;
        for pending in std::mem::take(&mut recovery.detaches) {
            if pending.generation==door.generation && let Some(parent)=&mut door.parent {
                parent.send(crate::io::ms(start),vec![Envelope::Result(messages::api::EnvelopeResult{
                    route:0,call:pending.call.call,outcome:Outcome::Ok(Vec::new()),
                })])?;
            }
        }
    }

    }
    unreachable!("retained login lifetime ended")
}

/// A host carrier ended under its terminal: retain the login, but tell its local the route was lost.
fn lost(client: &mut view::Client, error: std::io::Error) -> std::io::Result<view::Disposition> {
    if error.kind() == std::io::ErrorKind::UnexpectedEof && client.door.parent.is_some() && !client.door.closed {
        // Only a detach in progress already said so. Recovery remains present after a successful reopen.
        if client.door.recovery.as_ref().is_none_or(|state| state.phase != view::Phase::Detaching) {
            client.door.offline(&mut client.journal, crate::io::ms(client.start), error.to_string())?;
        }
        Ok(view::Disposition::Detached)
    } else { Err(error) }
}

/// A launch attempt's outcome once its `cleanup` ran. Once the broker decided a detach (`detached`), a cleanup failing
/// after it (a carrier whose peer is already gone) is noted and the detach still stands, so its ssh.detach is answered;
/// otherwise the first error wins.
fn settle(result: std::io::Result<i32>, cleanup: std::io::Result<()>, detached: bool) -> std::io::Result<i32> {
    match (result, cleanup) {
        (Ok(code), Err(error)) if detached => { note!("dispatch-helper: detached; its cleanup failed: {}\r", term::osc_text(&error.to_string())); Ok(code) }
        (result, cleanup) => result.and_then(|code| cleanup.map(|()| code)),
    }
}

/// `launch KEY [ARGS...]`: configure the actual owner, then run its native foreground command.
fn launch(args:&[OsString])->std::io::Result<i32>{
    use messages::api::{self,Call,commands,EnvelopeCall,Outcome};
    let key=args.first().and_then(|a|a.to_str()).ok_or_else(||std::io::Error::other("missing harness key"))?;
    let arguments=args[1..].iter().map(|a|a.clone().into_string()).collect::<Result<Vec<_>,_>>().map_err(|_|std::io::Error::other("non-UTF-8 launch argument"))?;
    if crate::launch::configures(key,&arguments){if let Some(endpoint)=crate::hooks::endpoint(){
        let params=api::ChatSetupParams{harness:key.into(),enabled:None,chat:None,terminal:None};
        match crate::hooks::exchange(std::path::Path::new(&endpoint),EnvelopeCall{route:0,call:1,part:commands::ChatSetup::PART,command:commands::ChatSetup::ID,params:params.encoded()},std::time::Duration::from_secs(12)){
            Ok(Outcome::Ok(bytes))=>{commands::ChatSetup::read_result(&bytes).ok_or(std::io::ErrorKind::InvalidData)?;},
            Ok(Outcome::Error(error))=>return Err(std::io::Error::other(error)),
            Ok(_)=>return Err(std::io::ErrorKind::InvalidData.into()),
            // A terminal that outlived the helper that made it (a multiplexer's pane keeps the environment it was
            // started with): no helper answers there any more, so the program runs as it would without Dispatch, as
            // an unavailable hook owner leaves the agent's native UI in charge.
            Err(error) if gone(&error)=>note!("dispatch-helper: no helper at this terminal's endpoint ({error}); {key} runs without Dispatch\r"),
            Err(error)=>return Err(error),
        }
    }}
    crate::launch::run(key,&arguments)
}

/// The endpoint's helper is gone: its socket (or its runtime folder) no longer exists, or nothing listens on it.
fn gone(error:&std::io::Error)->bool{matches!(error.kind(),std::io::ErrorKind::NotFound|std::io::ErrorKind::ConnectionRefused)}

/// Native hook input is parsed only here; the private helper endpoint sees generated typed fields.
/// As before, an unavailable hook owner leaves the agent's native UI in charge.
fn hook(args:&[String])->std::io::Result<()>{
    let result=(||->std::io::Result<()>{
        use std::io::{Read,Write};use messages::api::{self,Call,commands,Outcome};
        let Some(key)=args.first()else{return Ok(())};if !["agy","claude","codex","pi"].contains(&key.as_str()){return Ok(())}
        // Grok runs the hooks of ~/.claude/settings.json too (its own variable marks each): they are not Claude's events.
        if std::env::var_os("GROK_HOOK_EVENT").is_some(){return Ok(())}
        let endpoint=args.get(1).map(PathBuf::from).or_else(||crate::hooks::endpoint().map(PathBuf::from));
        let mut input=File::from(std::io::stdin().as_fd().try_clone_to_owned()?);crate::io::nonblocking(input.as_raw_fd())?;
        let deadline=std::time::Instant::now()+std::time::Duration::from_secs(2);let mut original=Vec::new();for _ in 0..{
            let remaining=deadline.checked_duration_since(std::time::Instant::now()).ok_or(std::io::ErrorKind::TimedOut)?;
            let ready=crate::io::wait(&[(input.as_raw_fd(),false)],Some(remaining.as_millis().try_into().unwrap_or(u64::MAX)));
            if !ready.first().is_some_and(|r|r.0){continue}let mut bytes=[0;65536];match input.read(&mut bytes){Ok(0)=>break,Ok(n)=>{if n>crate::hooks::LIMIT.saturating_sub(original.len()){return Err(std::io::ErrorKind::InvalidData.into())}original.extend_from_slice(&bytes[..n]);},Err(e) if matches!(e.kind(),std::io::ErrorKind::Interrupted|std::io::ErrorKind::WouldBlock)=>continue,Err(e)=>return Err(e)}
        }
        let doc=json::Json::parse(std::str::from_utf8(&original).map_err(|_|std::io::ErrorKind::InvalidData)?).map_err(std::io::Error::other)?;
        let submission=crate::parts::chat::hooks::read(doc,key).map_err(std::io::Error::other)?;
        let interactive=matches!(&submission.event,api::ChatHook::Question(_));
        let params=api::ChatIngestParams{capability:crate::hooks::capability().unwrap_or_default(),source:crate::process::identity(std::process::id())?,agent:submission.agent.map(crate::process::identity).transpose()?,harness:key.clone(),conversation:submission.conversation.clone(),directory:submission.directory.clone(),transcript:submission.transcript.clone(),event:submission.event.clone()};
        let outcome=crate::hooks::forward(endpoint.as_deref(),args.get(1).is_some(),params,std::time::Duration::from_secs(if interactive{180}else{30}));
        let answers=match outcome{Ok(Outcome::Ok(bytes))=>commands::ChatIngest::read_result(&bytes).ok_or(std::io::ErrorKind::InvalidData)?.answers,Ok(_) if key=="codex"&&interactive=>None,Err(error) if key=="codex"&&interactive&&crate::hooks::rejected(&error)=>None,Ok(_)=>return Ok(()),Err(error)=>return Err(error)};
        let native=submission.answer(answers).map_err(std::io::Error::other)?;std::io::stdout().write_all(&native)?;Ok(())
    })();
    // Hook failures have always been fail-open. No generated/native secret input goes to stderr.
    let _=result;Ok(())
}

/// What a reconnect's authentication hears from its local: the result of one of its own calls (`create`: the terminal it
/// makes, `view`: its view of it, `retiring`: its kill), its view's end (its status), another notification of its local's
/// (dropped), or an envelope it holds for the host (`Door::held`). Its own calls' results are never the host's: the host
/// made none of them.
#[derive(Debug, PartialEq)]
enum Authentication { Created(messages::api::Outcome), Viewed(messages::api::Outcome), Retired(messages::api::Outcome), Ended(Option<i32>), Dropped, Host(messages::api::Envelope) }

fn authentication_heard(envelope: messages::api::Envelope, create: u64, view: Option<u64>, retiring: Option<u64>) -> Authentication {
    use messages::api::{Envelope, Notify, notify};
    match envelope {
        Envelope::Result(r) if r.call==create=>Authentication::Created(r.outcome),
        Envelope::Result(r) if Some(r.call)==retiring=>Authentication::Retired(r.outcome),
        Envelope::Result(r) if Some(r.call)==view=>Authentication::Viewed(r.outcome),
        Envelope::Notify(n)=>match Notify::read(n.part,n.notify,&n.data){
            Some(Notify::Pty(notify::Pty::State(state))) if state.object==view::FIRST && state.state.is_none()=>Authentication::Ended(state.status),
            _=>Authentication::Dropped,
        },
        other=>Authentication::Host(other),
    }
}

#[cfg(test)]
#[path = "cli.test.rs"]
mod tests;
