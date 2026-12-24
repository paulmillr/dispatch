//! Tests that start processes (tmux, herdr, shells, sshd, a live helper) run in the bed's world (helper/bed net.py),
//! never the host's: `if isolation::isolated() { return; }` first in such a test runs it again in its own user, mount,
//! PID, network and UTS namespaces, as the bed's account `user` (home /tmp/home) on host `hostname` with the bed's
//! machine and boot ids, a private /tmp and a cleared environment, in a root of its own; every process it leaves ends
//! with it. The root is this account's, as a host's is root's: what a check trusts only when no other account can
//! replace it (owned by root or this account up to "/") is trusted here as it is on a host. The host's programs,
//! libraries and configuration are bound into it read-only, and the programs such checks run are this account's own
//! copies, first on PATH: the user namespace shows the host's root-owned files as nobody's.
//! Why: a test's in-process helper found the host's default tmux server and attached to it. Namespaces
//! alone would not have stopped it (the same uid, the host's /tmp/tmux-<uid>/default still there, tmux ignores
//! TMPDIR): the private /tmp and the cleared environment are part of the mechanism.
//! Linux only (unshare); elsewhere a test runs as it is.
#[cfg(target_os = "linux")]
use std::process::{Command, Output};

/// The name of the test a namespace runs; set only in that run.
const OWNER: &str = "DISPATCH_TEST_NAMESPACE";

/// This process is a test run in one of these namespaces.
pub fn inside() -> bool {
    std::env::var_os(OWNER).is_some()
}

/// A short folder of this run's for what holds Unix sockets (a tmux or herdr server's, a helper's HOME): sun_path holds
/// 104 bytes on macOS, 108 on Linux. In a namespace its private /tmp (TMPDIR names the same folder by the host's deeper
/// path); elsewhere the run's DISPATCH_TEST_ROOT (helper/.cargo/config.toml), else TMPDIR, which other runs share.
pub fn sockets() -> std::path::PathBuf {
    if inside() {
        return "/tmp".into();
    }
    let root = std::env::var_os("DISPATCH_TEST_ROOT").map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    std::fs::create_dir_all(&root).unwrap();
    root
}

/// The pinned tool `name` (scripts/test-tools.lock.json, linked into build/test-tools/bin by scripts/setup-test-tools.py):
/// tests run that herdr and tmux, never whichever the host has.
pub fn tool(name: &str) -> std::path::PathBuf {
    let path = tools().join(name);
    assert!(path.is_file(), "pinned {name} missing at {}: run python3 scripts/setup-test-tools.py", path.display());
    path
}

fn tools() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../build/test-tools/bin")
}

/// Run the calling test again in a namespace: true where it was called (it passed there: return at once), false in
/// that run and off Linux.
pub fn isolated() -> bool {
    #[cfg(target_os = "linux")]
    if !inside() {
        let name = std::thread::current().name().expect("a test's own thread").to_owned();
        let output = namespace(|command| {
            command.args(["--exact", &name, "--nocapture"]).env(OWNER, &name);
        });
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        // `--exact` matching nothing would pass without running the test.
        assert!(output.status.success() && output.stdout.starts_with(b"\nrunning 1 test\n"),
            "isolated test {name}: {}\n{}\n{}", output.status, text(&output.stdout), text(&output.stderr));
        return true;
    }
    // The host's configured socket root vanished with its /tmp. Prepare it in this test's private namespace,
    // including tests that construct real surface parts rather than Helper::fixture.
    #[cfg(target_os = "linux")]
    if let Some(root) = std::env::var_os("DISPATCH_TEST_ROOT") {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(root).unwrap();
    }
    false
}

/// The bed's account (helper/bed net.py: `user`, the fixture identity): its home on the namespace's /tmp, its shell.
#[cfg(target_os = "linux")]
const HOME: &str = "/tmp/home";
#[cfg(target_os = "linux")]
const SHELL: &str = "/bin/bash";

/// What a helper runs only when no other account can replace it: the files plugin's git and its signature checks'.
#[cfg(target_os = "linux")]
const TRUSTED: [&str; 3] = ["git", "gpg", "ssh-keygen"];

/// The namespace's own copies of TRUSTED (those the run's PATH has), beside the run's binaries: made once per test
/// binary, again only when the host's program changed (size or time), each copy renamed into place whole.
#[cfg(target_os = "linux")]
fn programs() -> std::path::PathBuf {
    use std::os::unix::fs::MetadataExt;
    static MADE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    MADE.get_or_init(|| {
        let own = std::env::current_exe().unwrap().parent().unwrap().join("isolation");
        std::fs::create_dir_all(own.join("bin")).unwrap();
        // No other account may replace them (the helper trusts nothing else), whatever the run's umask.
        for directory in [own.join("bin"), own.clone()] {
            std::fs::set_permissions(directory, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        }
        let path = std::env::var_os("PATH").unwrap_or_default();
        for name in TRUSTED {
            let Some(source) = std::env::split_paths(&path).map(|dir| dir.join(name)).find(|path| path.is_file()) else { continue };
            let (from, to) = (std::fs::metadata(&source).unwrap(), own.join("bin").join(name));
            if std::fs::metadata(&to).is_ok_and(|copy| copy.len() == from.len() && copy.mtime() >= from.mtime()) { continue }
            let part = own.join("bin").join(format!(".{name}.{}", std::process::id()));
            std::fs::copy(&source, &part).unwrap();
            std::fs::rename(&part, &to).unwrap();
        }
        own
    }).clone()
}

/// This test binary run again in a fresh namespace (`configure` adds its arguments and environment); its output once
/// the namespace has ended, and with it every process the run started.
#[cfg(target_os = "linux")]
pub fn namespace(configure: impl FnOnce(&mut Command)) -> Output {
    use std::os::unix::{fs::DirBuilderExt, process::CommandExt};
    use std::sync::atomic::{AtomicU64, Ordering};
    unsafe extern "C" {
        fn getuid() -> u32;
        fn getgid() -> u32;
    }
    static MADE: AtomicU64 = AtomicU64::new(0);
    // On disk: the namespace's /tmp and the files bound over the host's. A workspace runner can provide an
    // independent backing directory outside /tmp, whose original mount is not visible after pivot_root.
    let backing = std::env::var_os("DISPATCH_FIXTURE_ROOT").map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    let root = backing.join(format!("dispatch-isolated-{}-{}", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed)));
    std::fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    for directory in ["etc", "tmp", "tmp/home"] {
        std::fs::create_dir(root.join(directory)).unwrap();
    }
    // SAFETY: plain libc queries without arguments.
    let (uid, gid) = unsafe { (getuid(), getgid()) };
    // Host groups are not mapped in this user namespace. In particular, sshd must not chown a PTY to host "tty".
    for (name, text) in [
        ("passwd", format!("user:x:{uid}:{gid}:user:{HOME}:{SHELL}\n")),
        ("group", format!("user:x:{gid}:\n")),
        ("hostname", "hostname\n".into()),
        ("machine-id", "00000000000000000000000000000001\n".into()),
        ("boot_id", "00000000-0000-0000-0000-000000000001\n".into()),
    ] {
        std::fs::write(root.join("etc").join(name), text).unwrap();
    }
    let mut command = Command::new("unshare");
    command.args(["--user", "--map-current-user", "--keep-caps", "--pid", "--fork", "--kill-child", "--mount", "--net", "--uts"])
        .args(["python3", "-I", "-B", "-c", SETUP]).arg(&root).arg(programs()).arg(std::env::current_exe().unwrap())
        .env_clear()
        // The run's own settings: libtest's, this repo's test instruments, the gate's allocator limit. Nothing of the
        // account.
        .envs(std::env::vars_os().filter(|(name, _)| {
            let name = name.to_string_lossy();
            ["RUST_", "DISPATCH_", "MALLOC_"].iter().any(|prefix| name.starts_with(prefix))
        }))
        // Where its tools are: the namespace's own trusted programs first, the pinned tmux and herdr, then the run's PATH.
        .env("PATH", std::env::join_paths([std::path::PathBuf::from("/own/bin"), tool("tmux").parent().unwrap().to_owned()].into_iter()
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()))).unwrap())
        .envs([("HOME", HOME), ("USER", "user"), ("LOGNAME", "user"), ("SHELL", SHELL), ("TZ", "UTC"), ("LANG", "en_US.UTF-8")])
        // The namespace's /tmp by the path its run's files are on: a hard link from them may not cross a mount.
        .env("TMPDIR", root.join("tmp"));
    let parent = std::process::id();
    // The test owns unshare, unshare owns PID 1, and PID 1's exit ends every process left in the namespace.
    // SAFETY: the hook only calls async-signal-safe prctl/getppid between fork and exec.
    unsafe {
        command.pre_exec(move || {
            unsafe extern "C" {
                fn prctl(option: i32, ...) -> i32;
                fn getppid() -> i32;
            }
            if prctl(1 /* PR_SET_PDEATHSIG */, 9, 0, 0, 0) < 0 || getppid() as u32 != parent {
                return Err(std::io::Error::other("test owner ended"));
            }
            Ok(())
        });
    }
    configure(&mut command);
    let output = command.output();
    let removed = std::fs::remove_dir_all(&root);
    let output = output.unwrap();
    removed.unwrap();
    output
}

/// PID 1: a root of its own (the host's top level bound in, programs, libraries and configuration read-only; its own
/// /tmp, a directory on the host's disk bound in as the bed's is (helper/bed net.py); its own /proc and trusted
/// programs at /own; the bed's files over the host's), host name and loopback; then the test, without the setup's
/// capabilities. It reaps what the test detaches meanwhile, and
/// exits with the test. A user namespace may mount a /proc only while a whole one is still visible: before the old root
/// goes.
#[cfg(target_os = "linux")]
const SETUP: &str = "import ctypes,itertools,os,shutil,socket,subprocess,sys
root,own=sys.argv[1],sys.argv[2]
new=os.path.join(root,'root')
search=os.environ.get('PATH','')+':/usr/sbin:/sbin'
def run(*args): subprocess.run([shutil.which(args[0],path=search),*args[1:]],check=True)
def at(name): return os.path.join(new,name)
libc=ctypes.CDLL(None,use_errno=True)
libc.mount.argtypes=[ctypes.c_char_p,ctypes.c_char_p,ctypes.c_char_p,ctypes.c_ulong,ctypes.c_void_p]
MS_BIND,MS_REC=4096,16384
def bind(source,target,recursive=False):
 if libc.mount(os.fsencode(source),os.fsencode(target),None,MS_BIND|(MS_REC if recursive else 0),None)!=0:
  error=ctypes.get_errno(); raise OSError(error,os.strerror(error),target)
os.mkdir(new,0o755)
bind(new,new)
for name in sorted(os.listdir('/')):
 host=os.path.join('/',name)
 if name in ('tmp','proc','root','lost+found'): continue
 if os.path.islink(host): os.symlink(os.readlink(host),at(name)); continue
 if not os.path.isdir(host): continue
 os.mkdir(at(name)); bind(host,at(name),True)
 if name in ('usr','etc','bin','sbin','lib','lib32','lib64'): run('mount','-o','remount,bind,ro',at(name))
for name,source in [('tmp',os.path.join(root,'tmp')),('own',own)]:
 os.mkdir(at(name)); bind(source,at(name))
run('mount','-o','remount,bind,ro',at('own'))
for name in ['passwd','group','hostname','machine-id']: bind(os.path.join(root,'etc',name),at('etc/'+name))
os.mkdir(at('proc')); run('mount','-t','proc','proc',at('proc'))
bind(os.path.join(root,'etc','boot_id'),at('proc/sys/kernel/random/boot_id'))
os.mkdir(at('.old')); run('pivot_root',new,at('.old')); os.chdir('/')
run('umount','-l','/.old'); os.rmdir('/.old')
socket.sethostname('hostname')
run('ip','link','set','dev','lo','up')
pid=os.fork()
if pid==0:
 assert ctypes.CDLL(None).prctl(47,4,0,0,0)==0 # PR_CAP_AMBIENT_CLEAR_ALL
 os.execv(sys.argv[3],sys.argv[3:])
for _ in itertools.count():
 child,status=os.wait()
 if child==pid: sys.exit(os.waitstatus_to_exitcode(status))
";

#[cfg(test)]
#[path = "lib.test.rs"]
mod tests;
