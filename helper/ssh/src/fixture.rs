use super::*;
use std::{net::{TcpListener, TcpStream}, os::{fd::OwnedFd, unix::process::CommandExt}, process::{Child, Command, Stdio}, sync::{Mutex, atomic::{AtomicBool, Ordering}}};

/// The live fixtures run in helper/isolation's namespace: its own loopback, processes, account and environment.
pub use isolation::isolated;

fn owned() {
    #[cfg(target_os = "linux")]
    assert!(isolation::inside(), "live fixtures require fixture::isolated before starting a server");
}

pub struct Server {
    pub root: PathBuf,
    pub port: u16,
    pub user: String,
    stop: Arc<AtomicBool>,
    children: Arc<Mutex<Vec<Child>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    pub fn new() -> Self { Self::with("") }

    /// The server with `extra` sshd_config lines after its own.
    pub fn with(extra: &str) -> Self {
        owned();
        let root = root("sshd");
        std::fs::create_dir(root.join("home")).unwrap();
        std::fs::set_permissions(root.join("home"), std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        for name in ["host", "user"] {
            assert!(Command::new("/usr/bin/ssh-keygen").args(["-q", "-t", "ed25519", "-N", "", "-f"]).arg(root.join(name)).status().unwrap().success());
        }
        std::fs::copy(root.join("user.pub"), root.join("authorized")).unwrap();
        let user = std::env::var("USER").unwrap();
        let config = format!("HostKey {}\nAuthorizedKeysFile {}\nStrictModes no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nUsePAM no\nPubkeyAuthentication yes\nLogLevel ERROR\nSetEnv HOME={} BASH_ENV=/dev/null ENV=/dev/null PATH=/usr/bin:/bin\n{extra}", root.join("host").display(), root.join("authorized").display(), root.join("home").display());
        std::fs::write(root.join("config"), config).unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::fs::write(root.join("known"), format!("[127.0.0.1]:{port} {}", std::fs::read_to_string(root.join("host.pub")).unwrap())).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let children = Arc::new(Mutex::new(vec![]));
        let thread = {
            let (root, stop, children) = (root.clone(), stop.clone(), children.clone());
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let stream = stream.unwrap();
                    if stop.load(Ordering::Acquire) { break; }
                    let input = OwnedFd::from(stream.try_clone().unwrap());
                    let output = OwnedFd::from(stream);
                    let log = std::fs::OpenOptions::new().create(true).append(true).open(root.join("server.log")).unwrap();
                    let child = Command::new("/usr/sbin/sshd").args(["-i", "-e", "-f"]).arg(root.join("config"))
                        .stdin(Stdio::from(input)).stdout(Stdio::from(output)).stderr(log).process_group(0).spawn().unwrap();
                    children.lock().unwrap().push(child);
                }
            })
        };
        Self { root, port, user, stop, children, thread: Some(thread) }
    }

    /// OpenSSH to this server only: its key, its known host, no agent and no account configuration.
    pub fn command(&self) -> Vec<String> {
        vec!["/usr/bin/env".into(), "-u".into(), "SSH_AUTH_SOCK".into(), "-u".into(), "SSH_AGENT_PID".into(), "/usr/bin/ssh".into(), "-F".into(), "/dev/null".into(), "-p".into(), self.port.to_string(), "-l".into(), self.user.clone(),
            "-i".into(), self.root.join("user").display().to_string(), "-oIdentitiesOnly=yes".into(), "-oStrictHostKeyChecking=yes".into(),
            "-oLogLevel=ERROR".into(), format!("-oUserKnownHostsFile={}", self.root.join("known").display())]
    }

    /// The connections still open (their sshd running).
    pub fn connections(&self) -> usize {
        self.children.lock().unwrap().iter_mut().map(|child| usize::from(child.try_wait().unwrap().is_none())).sum()
    }

    /// Every connection lost at once (its sshd killed, as a network drop leaves the client with a dead socket).
    pub fn kill(&self) {
        unsafe extern "C" { fn kill(pid: i32, signal: i32) -> i32; }
        // The unreaped leader pins the process-group id created exclusively for this fixture child; one reaped already
        // pins nothing, its id may be another's.
        for child in self.children.lock().unwrap().iter_mut() {
            if child.try_wait().unwrap().is_none() {
                unsafe { kill(-(child.id() as i32), 9); }
                child.wait().unwrap();
            }
        }
    }

    pub fn openssh(&self) -> OpenSsh {
        OpenSsh::new(self.command(), "127.0.0.1".into(), Duration::ZERO).unwrap()
    }

    /// The in-process transport, on the OpenSSH engine table (Linux has no app engine).
    pub fn in_process(&self) -> crate::InProcess {
        crate::InProcess::new(self.options(), self.trust(), self.auth())
    }

    pub fn options(&self) -> engine::ConnectOptions {
        engine::ConnectOptions { engine: crate::openssh_engine::engine(), host: "127.0.0.1".into(), port: self.port, timeout: Duration::from_secs(60), keepalive_interval: Duration::from_secs(15), keepalive_max: 3 }
    }

    pub fn trust(&self) -> Arc<dyn engine::SessionEvents> {
        use engine::{BoxFuture, Code, HostKey, SessionEvents};
        struct Trust(Vec<u8>);
        impl SessionEvents for Trust {
            fn host_key(&self, key: HostKey) -> BoxFuture<bool> { let yes = key.openssh.as_bytes().split(|b| *b == b' ').take(2).collect::<Vec<_>>() == self.0.split(|b| *b == b' ').take(2).collect::<Vec<_>>(); Box::pin(async move { yes }) }
            fn disconnected(&self, _: Code, _: String) {}
        }
        Arc::new(Trust(std::fs::read(self.root.join("host.pub")).unwrap()))
    }

    pub fn auth(&self) -> Arc<dyn Fn(Arc<engine::Session>) -> engine::BoxFuture<engine::AuthOutcome> + Send + Sync> {
        let key = crate::openssh_engine::engine().parse_key(&std::fs::read(self.root.join("user")).unwrap(), None).unwrap();
        let user = self.user.clone();
        Arc::new(move |session| {
            let (user, key) = (user.clone(), key.clone()); Box::pin(async move { session.auth_key(&user, &key, false).await })
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        self.thread.take().unwrap().join().expect("SSH fixture accept thread panicked");
        self.kill();
        // Its home holds what the tests installed there (a helper binary is hundreds of MB).
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
