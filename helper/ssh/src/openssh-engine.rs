//! An engine table (`client::Table`) over OpenSSH, for the live tests on a system without the app's Swift engine
//! (Linux). Test instrument only: the iPhone registers Mobile/Transport's `HelperSSHEngine`. One session is one
//! OpenSSH ControlMaster (`ssh -M`), started by the first key login; a channel is one `ssh -S` client on it, its stdin
//! and stdout the engine's socketpair, its stderr the channel's stderr. The host key question shows what
//! `ssh-keyscan` read; trusted, it is the session's only known host. Passwords, prompts, external signers and resizes
//! are not modelled (a refusal naming publickey; resizes dropped): the Swift engine's own tests cover them.
use crate::client::{Bytes, Code, Engine, Table, dispatch_ssh_auth_done, dispatch_ssh_connected, dispatch_ssh_disconnected, dispatch_ssh_exited,
    dispatch_ssh_host_key, dispatch_ssh_key_parsed, dispatch_ssh_opened, dispatch_ssh_stderr};
use std::ffi::{CStr, CString, c_char, c_void};
use std::fs::File;
use std::io::Read;
use std::os::{fd::{IntoRawFd, OwnedFd}, unix::{fs::PermissionsExt, net::UnixStream}};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, OnceLock, atomic::{AtomicBool, AtomicUsize, Ordering}};

/// The table, for the process's life.
pub fn engine() -> Engine {
    static TABLE: OnceLock<&'static Table> = OnceLock::new();
    Engine(TABLE.get_or_init(|| Box::leak(Box::new(Table {
        context: std::ptr::null_mut(), connect, cancel_connect, answer_host_key, close, release, peer, auth_password, auth_key, auth_signer,
        auth_keyboard_interactive, answer_signature, answer_prompt, exec, shell, resize, release_shell, parse_key, release_key,
        direct_login, login_answered,
    }))))
}

/// What KeyLogins heard (host, port, user, key, answer), in order; `direct_login` answers from `DIRECT`.
pub static ANSWERS: Mutex<Vec<(String, u16, String, String, i32)>> = Mutex::new(Vec::new());
pub static DIRECT: Mutex<Vec<(String, u16, String, String)>> = Mutex::new(Vec::new());
/// Each key login asked of the engine: the session's port and whether it went direct (the signed request without the
/// query, upstream 00bcfa5). OpenSSH logs in either way (it has no direct request): the record is what was asked.
pub static KEY_LOGINS: Mutex<Vec<(u16, bool)>> = Mutex::new(Vec::new());

fn text(value: *const c_char) -> String { if value.is_null() { String::new() } else { unsafe { CStr::from_ptr(value) }.to_string_lossy().into_owned() } }
fn folder() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    // Its ControlMaster socket is below it: the run's short folder for sockets (sun_path), not TMPDIR.
    let dir = isolation::sockets().join(format!("t-openssh-engine-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
fn ssh() -> Command {
    let mut command = Command::new("/usr/bin/ssh");
    command.env_remove("SSH_AUTH_SOCK").env_remove("SSH_AGENT_PID").args(["-F", "/dev/null", "-oLogLevel=ERROR", "-oBatchMode=yes"]);
    command
}

struct Question { answer: Mutex<Option<bool>>, ready: Condvar }

struct Session {
    host: String,
    /// The address the connect reached.
    peer: std::net::IpAddr,
    port: u16,
    dir: PathBuf,
    token: usize,
    keepalive: u32,
    master: Mutex<Option<Child>>,
    told: AtomicBool,
}
impl Session {
    fn socket(&self) -> PathBuf { self.dir.join("master") }
    /// The one `disconnected`.
    fn ended(&self, code: Code, message: &str) {
        if self.told.swap(true, Ordering::AcqRel) { return; }
        let message = CString::new(message).unwrap();
        unsafe { dispatch_ssh_disconnected(self.token as *mut c_void, code as i32, message.as_ptr()) };
    }
    fn client(&self) -> Command {
        let mut command = ssh();
        command.arg("-S").arg(self.socket()).args(["-oControlMaster=no", "-p", &self.port.to_string(), &self.host]);
        command
    }
}
unsafe fn session<'a>(handle: *mut c_void) -> &'a Arc<Session> { unsafe { &*(handle as *const Arc<Session>) } }

/// The connects in flight (by token): cancelled, and the pid of the `ssh-keyscan` whose socket is the connect's.
static CONNECTING: Mutex<Vec<(usize, bool, Option<u32>)>> = Mutex::new(Vec::new());
fn cancelled(token: usize) -> bool { CONNECTING.lock().unwrap().iter().any(|c| c.0 == token && c.1) }

unsafe extern "C" { fn kill(pid: i32, signal: i32) -> i32; }

unsafe extern "C" fn cancel_connect(_: *mut c_void, token: *mut c_void) {
    let mut connecting = CONNECTING.lock().unwrap();
    let Some(connect) = connecting.iter_mut().find(|c| c.0 == token as usize) else { return };
    connect.1 = true;
    // Unreaped (its waiter reaps it under this lock): the pid is still the keyscan's.
    if let Some(pid) = connect.2 { unsafe { kill(pid as i32, 9) }; }
}

unsafe extern "C" fn connect(_: *mut c_void, host: *const c_char, port: u16, timeout: u32, keepalive: u32, _: u32, token: *mut c_void) {
    let (host, token) = (text(host), token as usize);
    CONNECTING.lock().unwrap().push((token, false, None));
    std::thread::spawn(move || {
        let fail = |code: Code, message: &str| {
            CONNECTING.lock().unwrap().retain(|c| c.0 != token);
            let message = CString::new(message).unwrap();
            unsafe { dispatch_ssh_connected(token as *mut c_void, std::ptr::null_mut(), code as i32, message.as_ptr()) }
        };
        use std::net::ToSocketAddrs;
        // As the app engine (NetworkStream): the resolver's addresses in order, the first that connects is the peer.
        let Ok(found) = (host.as_str(), port).to_socket_addrs().map(|found| found.collect::<Vec<_>>()) else { return fail(Code::HostNotFound, "no address for the host") };
        if found.is_empty() { return fail(Code::HostNotFound, "no address for the host"); }
        let wait = std::time::Duration::from_millis(timeout.max(1000).into());
        let Some(peer) = found.iter().find(|address| std::net::TcpStream::connect_timeout(address, wait).is_ok()).map(|address| address.ip()) else {
            return fail(Code::ConnectionRefused, "nothing answered");
        };
        let host = peer.to_string();
        let mut child = Command::new("/usr/bin/ssh-keyscan").args(["-T", &(timeout / 1000).max(1).to_string(), "-p", &port.to_string(), &host])
            .stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        {
            let mut connecting = CONNECTING.lock().unwrap();
            let connect = connecting.iter_mut().find(|c| c.0 == token).unwrap();
            connect.2 = Some(child.id());
            if connect.1 { unsafe { kill(child.id() as i32, 9) }; }
        }
        let mut stdout = Vec::new();
        child.stdout.take().unwrap().read_to_end(&mut stdout).unwrap();
        {
            // Reaped under the lock `cancel_connect` kills under: its pid is never another's.
            let mut connecting = CONNECTING.lock().unwrap();
            child.wait().unwrap();
            connecting.iter_mut().filter(|c| c.0 == token).for_each(|c| c.2 = None);
        }
        if cancelled(token) { return fail(Code::Cancelled, "the connect was cancelled"); }
        let line = String::from_utf8_lossy(&stdout).lines().find(|line| !line.starts_with('#')).map(str::to_owned);
        let Some(line) = line else { return fail(Code::ConnectionRefused, "nothing answered") };
        let key: Vec<&str> = line.split_whitespace().skip(1).take(2).collect();
        let dir = folder();
        std::fs::write(dir.join("scanned"), format!("{} {}\n", key[0], key[1])).unwrap();
        let print = Command::new("/usr/bin/ssh-keygen").arg("-lf").arg(dir.join("scanned")).output().unwrap();
        let fingerprint = String::from_utf8_lossy(&print.stdout).split_whitespace().nth(1).unwrap_or_default().to_owned();
        let question = Box::into_raw(Box::new(Question { answer: Mutex::new(None), ready: Condvar::new() }));
        let (algorithm, fingerprint, openssh) = (CString::new(key[0]).unwrap(), CString::new(fingerprint).unwrap(), CString::new(key.join(" ")).unwrap());
        unsafe { dispatch_ssh_host_key(token as *mut c_void, algorithm.as_ptr(), fingerprint.as_ptr(), openssh.as_ptr(), question.cast()) };
        let trusted = {
            let question = unsafe { &*question };
            let mut answer = question.answer.lock().unwrap();
            while answer.is_none() { answer = question.ready.wait(answer).unwrap(); }
            answer.unwrap()
        };
        drop(unsafe { Box::from_raw(question) });
        if cancelled(token) { return fail(Code::Cancelled, "the connect was cancelled"); }
        CONNECTING.lock().unwrap().retain(|c| c.0 != token);
        if !trusted { return fail(Code::HostKeyRejected, "Unknown server key"); }
        let name = if port == 22 { host.clone() } else { format!("[{host}]:{port}") };
        std::fs::write(dir.join("known"), format!("{name} {}\n", key.join(" "))).unwrap();
        let session = Arc::new(Session { host, peer, port, dir, token, keepalive, master: Mutex::new(None), told: AtomicBool::new(false) });
        unsafe { dispatch_ssh_connected(token as *mut c_void, Box::into_raw(Box::new(session)).cast(), 0, std::ptr::null()) };
    });
}

unsafe extern "C" fn answer_host_key(_: *mut c_void, question: *mut c_void, trust: bool) {
    let question = unsafe { &*(question as *const Question) };
    *question.answer.lock().unwrap() = Some(trust);
    question.ready.notify_all();
}

unsafe extern "C" fn close(_: *mut c_void, handle: *mut c_void) {
    let session = unsafe { session(handle) }.clone();
    let master = session.master.lock().unwrap().is_some();
    if master {
        let _ = session.client().args(["-O", "exit"]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    } else {
        session.ended(Code::Closed, "the connection closed");
    }
}

unsafe extern "C" fn release(context: *mut c_void, handle: *mut c_void) {
    unsafe { close(context, handle) };
    drop(unsafe { Box::from_raw(handle as *mut Arc<Session>) });
}

unsafe extern "C" fn peer(_: *mut c_void, handle: *mut c_void, out: *mut c_char, capacity: usize) -> usize {
    let bytes = unsafe { session(handle) }.peer.to_string().into_bytes();
    if bytes.len() + 1 > capacity { return 0; }
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr().cast(), out, bytes.len()); *out.add(bytes.len()) = 0; }
    bytes.len()
}

fn refuse(login: *mut c_void) { unsafe { dispatch_ssh_auth_done(login, 1, 2, false, std::ptr::null()) } }
unsafe extern "C" fn auth_password(_: *mut c_void, _: *mut c_void, _: Bytes<'_>, _: Bytes<'_>, login: *mut c_void) { refuse(login) }
unsafe extern "C" fn auth_signer(_: *mut c_void, _: *mut c_void, _: Bytes<'_>, _: *const u8, _: usize, _: bool, login: *mut c_void) { refuse(login) }
unsafe extern "C" fn auth_keyboard_interactive(_: *mut c_void, _: *mut c_void, _: Bytes<'_>, login: *mut c_void) { refuse(login) }
unsafe extern "C" fn answer_signature(_: *mut c_void, _: *mut c_void, _: *const u8, _: usize) {}
unsafe extern "C" fn answer_prompt(_: *mut c_void, _: *mut c_void, _: *const Bytes<'_>, _: usize) {}

/// A key login: the session's master, with this key.
unsafe extern "C" fn auth_key(_: *mut c_void, handle: *mut c_void, user: Bytes<'_>, key: *mut c_void, direct: bool, login: *mut c_void) {
    let (session, user, key, login) = (unsafe { session(handle) }.clone(), user.as_str().unwrap_or_default().to_owned(), unsafe { &*(key as *const PathBuf) }.clone(), login as usize);
    KEY_LOGINS.lock().unwrap().push((session.port, direct));
    std::thread::spawn(move || {
        let mut master = ssh();
        master.args(["-M", "-N", "-oControlPersist=no", "-oIdentitiesOnly=yes", "-oStrictHostKeyChecking=yes"]).arg("-S").arg(session.socket())
            .arg(format!("-oUserKnownHostsFile={}", session.dir.join("known").display())).arg("-i").arg(&key)
            .args(["-p", &session.port.to_string(), "-l", &user]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        if session.keepalive > 0 { master.arg(format!("-oServerAliveInterval={}", (session.keepalive / 1000).max(1))); }
        let Ok(mut child) = master.arg(&session.host).spawn() else { return refuse(login as *mut c_void) };
        // Logged in once its control socket listens; refused when it exits first.
        loop {
            if child.try_wait().unwrap().is_some() { return refuse(login as *mut c_void); }
            if session.client().args(["-O", "check"]).stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap().success() { break; }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let pid = child.id();
        *session.master.lock().unwrap() = Some(child);
        let watched = session.clone();
        std::thread::spawn(move || {
            // The master's end is the session's.
            loop {
                let ended = watched.master.lock().unwrap().as_mut().is_none_or(|child| child.try_wait().unwrap().is_some());
                if ended { break; }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let _ = pid;
            watched.ended(Code::Closed, "the connection closed");
        });
        unsafe { dispatch_ssh_auth_done(login as *mut c_void, 0, 0, false, std::ptr::null()) };
    });
}

/// One `ssh -S` client on the master: stdin and stdout the socket, stderr reported, its status the channel's.
fn channel(session: &Arc<Session>, mut client: Command, token: usize, stderr: bool) {
    let (ours, theirs) = UnixStream::pair().unwrap();
    let errors = if stderr { Stdio::piped() } else { Stdio::null() };
    let child = client.stdin(Stdio::from(OwnedFd::from(ours.try_clone().unwrap()))).stdout(Stdio::from(OwnedFd::from(ours))).stderr(errors).spawn();
    let Ok(mut child) = child else {
        let message = CString::new("the channel did not open").unwrap();
        return unsafe { dispatch_ssh_opened(token as *mut c_void, -1, Code::Closed as i32, message.as_ptr()) };
    };
    let _ = session;
    unsafe { dispatch_ssh_opened(token as *mut c_void, theirs.into_raw_fd(), 0, std::ptr::null()) };
    std::thread::spawn(move || {
        if let Some(mut errors) = child.stderr.take() {
            let mut buffer = [0u8; 4096];
            while let Ok(count) = errors.read(&mut buffer) { if count == 0 { break; } unsafe { dispatch_ssh_stderr(token as *mut c_void, buffer.as_ptr(), count) }; }
        }
        let status = child.wait().unwrap();
        let (kind, code) = match status.code() { Some(255) | None => (2, 0), Some(code) => (0, code as u32) };
        unsafe { dispatch_ssh_exited(token as *mut c_void, kind, code, std::ptr::null()) };
    });
}

unsafe extern "C" fn exec(_: *mut c_void, handle: *mut c_void, command: Bytes<'_>, token: *mut c_void) {
    let session = unsafe { session(handle) }.clone();
    let mut client = session.client();
    client.args(["-T", "--", command.as_str().unwrap_or_default()]);
    channel(&session, client, token as usize, true);
}

/// A terminal: one `ssh -tt` client on the master, on a pty of the asked size (resizes are the pty's, which ssh sends
/// as window changes), the pty bridged to the engine's socket. A server that refuses the terminal (`pty-req`, as
/// `PermitTTY no`) fails it, as the app's engine does: a first `ssh -tt` client hears the refusal.
unsafe extern "C" fn shell(_: *mut c_void, handle: *mut c_void, term: *const c_char, cols: u32, rows: u32, command: Bytes<'_>, token: *mut c_void) -> *mut c_void {
    use interop::sys;
    use std::os::fd::AsRawFd;
    let (session, token) = (unsafe { session(handle) }.clone(), token as usize);
    let opened = |fd: i32, code: Code, message: &str| { let message = CString::new(message).unwrap(); unsafe { dispatch_ssh_opened(token as *mut c_void, fd, code as i32, if fd < 0 { message.as_ptr() } else { std::ptr::null() }) } };
    let probe = {
        let (_master, path) = sys::pty().unwrap();
        let output = session.client().arg("-tt").args(["--", "true"]).stdin(sys::terminal(&path).unwrap()).stdout(sys::terminal(&path).unwrap()).output().unwrap();
        String::from_utf8_lossy(&output.stderr).into_owned()
    };
    if probe.contains("PTY allocation request failed") {
        opened(-1, Code::Refused, "the server refused the terminal (pty-req)");
        return Box::into_raw(Box::new(None::<File>)).cast();
    }
    let (master, path) = sys::pty().unwrap();
    let master = File::from(master);
    sys::resize(master.as_raw_fd(), cols as u16, rows as u16).unwrap();
    let mut client = session.client();
    client.env("TERM", text(term)).arg("-tt");
    if let Some(command) = command.as_str() { client.args(["--", command]); }
    client.stdin(sys::terminal(&path).unwrap()).stdout(sys::terminal(&path).unwrap()).stderr(sys::terminal(&path).unwrap());
    sys::controlled(&mut client);
    let Ok(child) = client.spawn() else { opened(-1, Code::Closed, "the channel did not open"); return Box::into_raw(Box::new(None::<File>)).cast() };
    // The pty's program side is the child's only: its end (EIO on the master) is the shell's.
    drop(client);
    let (ours, theirs) = UnixStream::pair().unwrap();
    opened(theirs.into_raw_fd(), Code::Ok, "");
    let child = Arc::new(Mutex::new(Some(child)));
    let (mut from, mut to) = (master.try_clone().unwrap(), ours.try_clone().unwrap());
    let output = std::thread::spawn(move || { let _ = std::io::copy(&mut from, &mut to); let _ = to.shutdown(std::net::Shutdown::Write); });
    {
        let (mut from, mut to, child) = (ours, master.try_clone().unwrap(), child.clone());
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut from, &mut to);
            // The helper let go: hang up the terminal (the child unreaped while held here: its pid is its own).
            if let Some(child) = child.lock().unwrap().as_ref() { unsafe { kill(child.id() as i32, 1) }; }
        });
    }
    std::thread::spawn(move || {
        let _ = output.join();
        let status = { let mut held = child.lock().unwrap(); let status = held.as_mut().unwrap().wait().unwrap(); *held = None; status };
        let (kind, code) = match status.code() { Some(255) | None => (2, 0), Some(code) => (0, code as u32) };
        unsafe { dispatch_ssh_exited(token as *mut c_void, kind, code, std::ptr::null()) };
    });
    Box::into_raw(Box::new(Some(master))).cast()
}
unsafe extern "C" fn resize(_: *mut c_void, shell: *mut c_void, cols: u32, rows: u32) {
    use std::os::fd::AsRawFd;
    if let Some(master) = unsafe { &*(shell as *const Option<File>) } { let _ = interop::sys::resize(master.as_raw_fd(), cols as u16, rows as u16); }
}
unsafe extern "C" fn release_shell(_: *mut c_void, shell: *mut c_void) { drop(unsafe { Box::from_raw(shell as *mut Option<File>) }) }

/// The file as OpenSSH reads it: kept in a private folder; its public half and fingerprint from ssh-keygen.
unsafe extern "C" fn parse_key(_: *mut c_void, file: *const u8, count: usize, passphrase: Bytes<'_>, token: *mut c_void) -> *mut c_void {
    let path = folder().join("key");
    std::fs::write(&path, unsafe { std::slice::from_raw_parts(file, count) }).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let passphrase = passphrase.as_str().unwrap_or_default();
    if passphrase.contains('\0') {
        unsafe { dispatch_ssh_key_parsed(token, Code::InvalidKey as i32, c"passphrase cannot be passed to ssh-keygen".as_ptr(),
            std::ptr::null(), std::ptr::null(), std::ptr::null()) };
        return std::ptr::null_mut();
    }
    let public = Command::new("/usr/bin/ssh-keygen").args(["-y", "-P", passphrase, "-f"]).arg(&path).output().unwrap();
    if !public.status.success() {
        let message = CString::new(String::from_utf8_lossy(&public.stderr).trim()).unwrap();
        let code = if passphrase.is_empty() { Code::WrongPassphrase } else { Code::InvalidKey };
        unsafe { dispatch_ssh_key_parsed(token, code as i32, message.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null()) };
        return std::ptr::null_mut();
    }
    let line = String::from_utf8_lossy(&public.stdout).trim().to_owned();
    std::fs::write(path.with_extension("pub"), format!("{line}\n")).unwrap();
    let print = Command::new("/usr/bin/ssh-keygen").arg("-lf").arg(path.with_extension("pub")).output().unwrap();
    let fingerprint = String::from_utf8_lossy(&print.stdout).split_whitespace().nth(1).unwrap_or_default().to_owned();
    let algorithm = line.split_whitespace().next().unwrap_or_default().to_owned();
    let (algorithm, line, fingerprint) = (CString::new(algorithm).unwrap(), CString::new(line).unwrap(), CString::new(fingerprint).unwrap());
    unsafe { dispatch_ssh_key_parsed(token, 0, std::ptr::null(), algorithm.as_ptr(), line.as_ptr(), fingerprint.as_ptr()) };
    Box::into_raw(Box::new(path)).cast()
}
unsafe extern "C" fn release_key(_: *mut c_void, key: *mut c_void) { drop(unsafe { Box::from_raw(key as *mut PathBuf) }) }

unsafe extern "C" fn direct_login(_: *mut c_void, host: *const c_char, port: u16, user: Bytes<'_>, key: Bytes<'_>) -> bool {
    DIRECT.lock().unwrap().contains(&(text(host), port, user.as_str().unwrap_or_default().to_owned(), key.as_str().unwrap_or_default().to_owned()))
}
unsafe extern "C" fn login_answered(_: *mut c_void, host: *const c_char, port: u16, user: Bytes<'_>, key: Bytes<'_>, answer: i32) {
    ANSWERS.lock().unwrap().push((text(host), port, user.as_str().unwrap_or_default().to_owned(), key.as_str().unwrap_or_default().to_owned(), answer));
}
