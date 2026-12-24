use super::*;
use crate::ssh::{Exit, OpenSsh};
use std::{os::unix::fs::PermissionsExt, path::PathBuf, sync::atomic::{AtomicU64, Ordering}, time::Duration};

// SSHTransportTests' BootstrapFixture: execute the host scripts, with only SSH replaced by a local exec wrapper.
struct Fixture {
    root: PathBuf,
    cached: PathBuf,
    params: SshOpenParams,
    transport: OpenSsh,
}

impl Fixture {
    fn new(checksums: bool) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!("dispatch-bootstrap-{}-{} quote ' space", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        for path in [&root, &root.join("home"), &root.join("bin"), &root.join("run")] {
            std::fs::create_dir(path).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        if !checksums {
            for name in ["uname", "id", "stat", "cut", "wc", "tr", "mkdir", "rmdir", "chmod", "mv", "rm", "cat"] {
                let path = ["/usr/bin", "/bin"].map(|base| std::path::Path::new(base).join(name)).into_iter().find(|p| p.is_file()).unwrap();
                std::os::unix::fs::symlink(path, root.join("bin").join(name)).unwrap();
            }
        }
        let payload = b"#!/bin/sh\nprintf 'bootstrapped:%s\\n' \"$*\"\n";
        let file = root.join("payload");
        std::fs::write(&file, payload).unwrap();
        let digest: String = messages::sha256::hash(payload).iter().map(|b| format!("{b:02x}")).collect();
        let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("macos", _) => "darwin-universal", (_, "aarch64") => "linux-aarch64", _ => "linux-x86_64",
        };
        let params = SshOpenParams { payload: vec![messages::api::SshPayload { platform: platform.into(), path: file.as_os_str().as_bytes().to_vec() }], ..Default::default() };
        let q = |name: &str| quote(root.join(name).to_str().unwrap());
        let script = format!(r#"#!/bin/sh
test "$1" != -G || exit 1
export HOME={home}
export PATH={path}
export XDG_RUNTIME_DIR={run}
for argument do command=$argument; done
case "$command" in
  *DISPATCH_PLATFORM*) stage=probe ;;
  *'cat >'*|*'gzip -dc >'*) stage=upload; printf 'upload\n' >> {uploads} ;;
  *DISPATCH_START*) stage=launch ;;
  *DISPATCH_NOEXEC*) stage=check ;;
  *DISPATCH_RUNTIME*) stage=runtime ;;
  *) exit 2 ;;
esac
printf '%s\n' "$stage" >> {stages}
if test "$stage" = probe && test -f {unsupported}; then printf 'DISPATCH_PLATFORM=Unknown:mips\n'; exit; fi
if test -f {pause} && test "$(cat {pause})" = "$stage"; then printf '%s\n' "$$" > {ready}; exec /bin/sleep 60; fi
if test -f {fail} && test "$(cat {fail})" = "$stage"; then rm -f {fail}; exit 1; fi
# A home folder that cannot run programs: `test -x` refuses what is in it (as on a noexec mount).
if test -f {noexec}; then
  # The script itself: the transport's and the bootstrap's `exec /bin/sh -c` taken off.
  eval "set -- ${{command#exec /bin/sh -c }}"; eval "set -- ${{1#exec /bin/sh -c }}"
  exec /bin/sh -c 'test() {{ if [ "$1" = -x ]; then case "$(pwd -P)" in "$HOME"/*) return 1;; "$XDG_RUNTIME_DIR"/*) if [ -f "$XDG_RUNTIME_DIR/noexec" ]; then return 1; fi;; esac; fi; command test "$@"; }}
'"$1"
fi
exec /bin/sh -c "$command"
"#, home=q("home"), run=q("run"), noexec=q("noexec"), path=quote(&format!("{}{}", root.join("bin").display(), if checksums { ":/usr/bin:/bin" } else { "" })), uploads=q("uploads"), stages=q("stages"), unsupported=q("unsupported"), pause=q("pause"), ready=q("ready"), fail=q("fail"));
        let wrapper = root.join("ssh");
        crate::io::executable(&wrapper, script.as_bytes());
        let transport = OpenSsh::new(vec![wrapper.to_str().unwrap().into()], "host".into(), Duration::ZERO).unwrap();
        Self { cached: root.join(format!("home/.dispatch/bin/versions/{digest}/dispatch-helper")), root, params, transport }
    }

    fn run(&self) -> io::Result<(Vec<u8>, State)> {
        let stop = Stop::default();
        let (channel, _, _) = start(&self.transport, &self.params, "local", &[], &stop, &crate::ssh::Provider::default(), None)??;
        let (mut input, mut lease) = channel.finish()?;
        let mut output = Vec::new();
        for _ in 0.. {
            let Some(text) = until(&mut input, &stop, None)? else { break };
            output.extend(text.bytes().chain([b'\n']));
        }
        Ok((output, ended(&mut lease, &stop)?))
    }

    fn uploads(&self) -> usize {
        std::fs::read_to_string(self.root.join("uploads")).unwrap_or_default().lines().count()
    }

    /// The commands the host ran, by stage, in order.
    fn stages(&self) -> Vec<String> {
        std::fs::read_to_string(self.root.join("stages")).unwrap_or_default().lines().map(String::from).collect()
    }

    fn installed(&self) -> (Vec<u8>, Vec<String>) {
        let mut names = std::fs::read_dir(self.cached.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect::<Vec<_>>();
        names.sort();
        (std::fs::read(&self.cached).unwrap(), names)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) { std::fs::remove_dir_all(&self.root).unwrap(); }
}

#[test]
fn concurrent_uploads_repair_corruption_and_recover_from_partial_input() {
    let fixture = Fixture::new(true);
    let expected = (b"bootstrapped:local\n".to_vec(), State { exit: Some(Exit::Status(0)), stderr: Vec::new() });
    let barrier = std::sync::Barrier::new(4);
    let outcomes = std::thread::scope(|scope| {
        let tasks = (0..4).map(|_| scope.spawn(|| { barrier.wait(); fixture.run().unwrap() })).collect::<Vec<_>>();
        tasks.into_iter().map(|t| t.join().unwrap()).collect::<Vec<_>>()
    });
    assert_eq!(outcomes, vec![expected.clone(); 4]);
    let payload = std::fs::read(fixture.root.join("payload")).unwrap();
    assert_eq!(fixture.installed(), (payload.clone(), vec!["dispatch-helper".into()]));
    let count = fixture.uploads();
    assert_eq!(fixture.run().unwrap(), expected);
    assert_eq!(fixture.uploads(), count, "an identical cache is reused");
    std::fs::write(&fixture.cached, vec![0; payload.len()]).unwrap();
    assert_eq!(fixture.run().unwrap(), expected);
    assert_eq!((fixture.installed(), fixture.uploads()), ((payload.clone(), vec!["dispatch-helper".into()]), count + 1));

    std::fs::remove_file(&fixture.cached).unwrap();
    let cat = fixture.root.join("bin/cat");
    crate::io::executable(&cat, b"#!/bin/sh\nprintf partial-upload; exit 1\n");
    assert_eq!(fixture.run().unwrap_err().to_string(), "could not install the helper: upload interrupted");
    assert_eq!(std::fs::read_dir(fixture.cached.parent().unwrap()).unwrap().count(), 0);
    std::fs::remove_file(cat).unwrap();
    assert_eq!(fixture.run().unwrap(), expected);
    assert_eq!(fixture.installed(), (payload, vec!["dispatch-helper".into()]));
}

/// A helper already in the cache starts with one command: the host's platform picked among the payload's, the cached
/// file checked and started in one exec, no probe before it (upstream 00bcfa5 SSHBootstrapScript.cachedLaunch,
/// CachedLaunchTests); one that is not there is placed as before. A home that cannot run programs starts the runtime
/// folder's copy in that one command too. The iPhone's (in-process ssh) only, as upstream: the Mac's setup is unchanged.
#[test]
fn a_cached_helper_starts_with_one_command() {
    let phone = || { let mut fixture = Fixture::new(true); fixture.params.transport = messages::api::SshTransport::Swift(messages::api::SshTransportSwift {
        port: None, user: String::new(), identity: Vec::new(), known: Vec::new(), credentials: None }); fixture };
    let fixture = Fixture::new(true);
    let expected = (b"bootstrapped:local\n".to_vec(), State { exit: Some(Exit::Status(0)), stderr: Vec::new() });
    assert_eq!(fixture.run().unwrap(), expected);
    let before = fixture.stages().len();
    assert_eq!(fixture.run().unwrap(), expected);
    assert_eq!(fixture.stages()[before..], ["probe", "launch"], "the Mac's setup probes first");

    let fixture = phone();
    assert_eq!(fixture.run().unwrap(), expected);
    assert_eq!(fixture.uploads(), 1);
    let before = fixture.stages().len();
    assert_eq!(fixture.run().unwrap(), expected);
    assert_eq!(fixture.stages()[before..], ["launch"], "the cached helper starts with one command");
    assert_eq!(fixture.uploads(), 1);

    let fixture = phone();
    std::fs::write(fixture.root.join("noexec"), b"").unwrap();
    assert_eq!(fixture.run().unwrap(), expected);
    let before = fixture.stages().len();
    assert_eq!(fixture.run().unwrap(), expected);
    assert_eq!(fixture.stages()[before..], ["launch"], "the runtime folder's copy starts with one command");
}

/// The iPhone ships its helpers gzipped (`<platform>.gz`, gzip(1) as build-ssh-helper.py's Python gzip): the host gets
/// the expanded helper, its size and checksum; a file that does not expand starts nothing and uploads nothing (upstream
/// HelperArchiveTests).
#[test]
fn a_gzipped_payload_installs_the_expanded_helper() {
    let mut fixture = Fixture::new(true);
    let plain = fixture.root.join("payload");
    assert!(std::process::Command::new("gzip").args(["-n", "-9", "-k"]).arg(&plain).status().unwrap().success());
    let archive = fixture.root.join("payload.gz");
    fixture.params.payload[0].path = archive.as_os_str().as_bytes().to_vec();
    assert_eq!(fixture.run().unwrap(), (b"bootstrapped:local\n".to_vec(), State { exit: Some(Exit::Status(0)), stderr: Vec::new() }));
    assert_eq!(fixture.installed(), (std::fs::read(&plain).unwrap(), vec!["dispatch-helper".into()]));
    let count = fixture.uploads();
    std::fs::write(&archive, b"not gzip").unwrap();
    assert_eq!(fixture.run().unwrap_err().to_string(), format!("SSH helper is missing or invalid ({}: Invalid)", archive.display()));
    assert_eq!(fixture.uploads(), count);
}

/// A home folder that cannot run programs (`test -x` refuses its verified copy: a noexec mount, a policy): the first
/// start uploads there once, learns it (DISPATCH_NOEXEC), and starts from the runtime folder (one upload there); a later
/// start goes there directly, nothing uploaded. With agent hooks (they run the home copy), or with no private runtime
/// folder, it says why instead (upstream df50934).
#[test]
fn a_home_that_cannot_run_programs_moves_the_helper_to_the_runtime_folder() {
    let mut fixture = Fixture::new(true);
    std::fs::write(fixture.root.join("noexec"), "").unwrap();
    let expected = (b"bootstrapped:local\n".to_vec(), State { exit: Some(Exit::Status(0)), stderr: Vec::new() });
    let digest = fixture.cached.parent().unwrap().file_name().unwrap().to_owned();
    let runtime = fixture.root.join("run/dispatch/bin/versions").join(&digest).join("dispatch-helper");
    assert_eq!((fixture.run().unwrap(), fixture.uploads(), runtime.is_file()), (expected.clone(), 2, true));
    assert_eq!((fixture.run().unwrap(), fixture.uploads()), (expected, 2));
    let home = "the home folder cannot run programs (noexec mount or policy), so the helper cannot start there";
    fixture.params.permission = Some(messages::api::PermissionDecision { capabilities: Some(vec!["hooks.configure".into()]) });
    assert_eq!(fixture.run().unwrap_err().to_string(), format!("{home}, and agent hooks need it: turn hooks off for this host to use the helper"));
    fixture.params.permission = None;
    // Hooks from the first start: one upload at home, nothing written to the runtime folder.
    let mut hooks = Fixture::new(true);
    std::fs::write(hooks.root.join("noexec"), "").unwrap();
    hooks.params.permission = Some(messages::api::PermissionDecision { capabilities: Some(vec!["hooks.configure".into()]) });
    assert_eq!((hooks.run().unwrap_err().to_string(), hooks.uploads(), std::fs::read_dir(hooks.root.join("run")).unwrap().count()),
        (format!("{home}, and agent hooks need it: turn hooks off for this host to use the helper"), 1, 0));
    std::fs::remove_dir_all(fixture.root.join("run")).unwrap();
    assert_eq!((fixture.run().unwrap_err().to_string(), fixture.uploads()), (format!("{home}; no private runtime folder (XDG_RUNTIME_DIR) to use instead"), 2));
}

/// A home folder that cannot run programs on a host with no private runtime folder (upstream
/// testHomeThatCannotRunProgramsWithoutARuntimeFolderSaysWhy): the start says why, after its one upload at home; a
/// second start says the same and uploads nothing more.
#[test]
fn a_home_that_cannot_run_programs_without_a_runtime_folder_says_why() {
    let fixture = Fixture::new(true);
    std::fs::write(fixture.root.join("noexec"), "").unwrap();
    std::fs::remove_dir_all(fixture.root.join("run")).unwrap();
    let why = "the home folder cannot run programs (noexec mount or policy), so the helper cannot start there; no private runtime folder (XDG_RUNTIME_DIR) to use instead";
    assert_eq!((fixture.run().unwrap_err().to_string(), fixture.uploads()), (why.to_string(), 1));
    assert_eq!((fixture.run().unwrap_err().to_string(), fixture.uploads()), (why.to_string(), 1));
}

/// A start that fails once with no reason of its own (the cache check said nothing: no helper there it could use) is
/// uploaded and started, as the app's install did; one with a setup reason fails with it (below).
#[test]
fn a_start_failing_without_a_reason_is_uploaded() {
    let fixture = Fixture::new(true);
    let expected = (b"bootstrapped:local\n".to_vec(), State { exit: Some(Exit::Status(0)), stderr: Vec::new() });
    assert_eq!(fixture.run().unwrap(), expected);
    let count = fixture.uploads();
    std::fs::write(fixture.root.join("fail"), "launch").unwrap();
    assert_eq!((fixture.run().unwrap(), fixture.uploads()), (expected, count + 1));
}

#[test]
fn unverifiable_and_unsafe_caches_fail_before_any_upload() {
    let fixture = Fixture::new(false);
    assert_eq!((fixture.run().unwrap_err().to_string(), fixture.uploads()), ("no sha256sum or shasum".into(), 0));

    for kind in ["file link", "directory link", "directory", "hard link", "folder link"] {
        let fixture = Fixture::new(true);
        fixture.run().unwrap();
        let uploads = fixture.uploads();
        let outside = fixture.root.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o700)).unwrap();
        let sentinel = outside.join("sentinel");
        std::fs::write(&sentinel, b"preserve me").unwrap();
        std::fs::set_permissions(&sentinel, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::remove_file(&fixture.cached).unwrap();
        match kind {
            "file link" => std::os::unix::fs::symlink(&sentinel, &fixture.cached).unwrap(),
            "directory link" => std::os::unix::fs::symlink(&outside, &fixture.cached).unwrap(),
            "directory" => std::fs::create_dir(&fixture.cached).unwrap(),
            "hard link" => std::fs::hard_link(&sentinel, &fixture.cached).unwrap(),
            "folder link" => {
                let directory = fixture.cached.parent().unwrap();
                std::fs::remove_dir(directory).unwrap();
                std::os::unix::fs::symlink(&outside, directory).unwrap();
            }
            _ => unreachable!(),
        }
        let reason = if kind == "folder link" { format!("unsafe folder {}", fixture.cached.parent().unwrap().file_name().unwrap().to_str().unwrap()) } else { "unsafe cached helper".into() };
        assert_eq!((fixture.run().unwrap_err().to_string(), fixture.uploads(), std::fs::read(&sentinel).unwrap()), (reason, uploads, b"preserve me".to_vec()), "{kind}");
        assert_eq!(std::fs::read_dir(&outside).unwrap().map(|e| e.unwrap().file_name()).collect::<Vec<_>>(), vec![std::ffi::OsString::from("sentinel")]);
    }
}

#[test]
fn unsupported_platforms_never_upload_and_probes_are_unambiguous() {
    let fixture = Fixture::new(true);
    std::fs::write(fixture.root.join("unsupported"), []).unwrap();
    let error = fixture.run().unwrap_err();
    assert_eq!((error.kind(), error.to_string(), fixture.uploads(), fixture.cached.exists()),
        (io::ErrorKind::Unsupported, "the helper runs on Linux or macOS on ARM64 or x86-64".into(), 0, false));
    for (probe, expected) in [
        ("Darwin:arm64", Ok("darwin-universal")), ("Darwin:x86_64", Ok("darwin-universal")),
        ("Linux:arm64", Ok("linux-aarch64")), ("Linux:aarch64", Ok("linux-aarch64")), ("Linux:x86_64", Ok("linux-x86_64")),
        ("Unknown:mips", Err(io::ErrorKind::Unsupported)), ("Linux:i686", Err(io::ErrorKind::Unsupported)),
    ] {
        assert_eq!(platform(&format!("banner\nDISPATCH_PLATFORM={probe}\n")).map_err(|e| e.kind()), expected);
    }
    for output in ["banner\n", "DISPATCH_PLATFORM=Linux:x86_64\nDISPATCH_PLATFORM=Darwin:arm64\n"] {
        assert_eq!(platform(output).unwrap_err().kind(), io::ErrorKind::Other);
    }
}

#[test]
fn cancellation_ends_the_channel_at_each_bootstrap_stage() {
    use crate::reactor::{Reactor, nonblocking};
    use std::{os::{fd::OwnedFd, unix::net::UnixStream}, time::Instant};
    for stage in ["probe", "upload", "launch"] {
        let fixture = Fixture::new(true);
        if stage == "launch" { fixture.run().unwrap(); }
        let path = std::ffi::CString::new(fixture.root.join("ready").as_os_str().as_bytes()).unwrap();
        #[cfg(target_vendor = "apple")]
        type Mode = u16;
        #[cfg(not(target_vendor = "apple"))]
        type Mode = u32;
        unsafe extern "C" { fn mkfifo(path: *const std::ffi::c_char, mode: Mode) -> i32; }
        // SAFETY: an owned fixture pathname and the platform's POSIX mode type.
        assert_eq!(unsafe { mkfifo(path.as_ptr(), 0o600) }, 0);
        let mut ready = File::options().read(true).write(true).open(fixture.root.join("ready")).unwrap();
        nonblocking(ready.as_raw_fd()).unwrap();
        std::fs::write(fixture.root.join("pause"), stage).unwrap();
        std::thread::scope(|scope| {
            let (control, cancel) = UnixStream::pair().unwrap();
            let stop = Stop(vec![OwnedFd::from(control)]);
            let (transport, params) = (&fixture.transport, &fixture.params);
            let worker = scope.spawn(move || start(transport, params, "local", &[], &stop, &crate::ssh::Provider::default(), None).and_then(|started| started).map(|(channel, _, _)| drop(channel)));
            let pid: u32 = until(&mut ready, &Stop::default(), None).unwrap().unwrap().parse().unwrap();
            let reactor = Reactor::new().unwrap();
            let exit = reactor.child(pid).unwrap();
            let cancelled = Instant::now();
            drop(cancel);
            // Upstream asserted < 3 s; the paused stage would last 60 s, so 10 s (the child's bound below) tells them apart.
            assert_eq!((worker.join().unwrap().unwrap_err().kind(), cancelled.elapsed() < Duration::from_secs(10)), (io::ErrorKind::Interrupted, true), "{stage}");
            let done = reactor.until(Instant::now() + Duration::from_secs(10)).unwrap().expect("cancelled child exits");
            assert!(exit.matches(done));
        });
    }
}

/// A home folder others can write: the start says why (the private-folder check's reason), uploads nothing and starts
/// nothing (upstream testFoldedLaunchStartsTheCachedHelperOrSaysWhy's unsafe home).
#[test]
fn an_unsafe_home_says_why_and_uploads_nothing() {
    let fixture = Fixture::new(true);
    std::fs::set_permissions(fixture.root.join("home"), std::fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!((fixture.run().unwrap_err().to_string(), fixture.uploads(), fixture.cached.exists()), ("home folder writable by others".into(), 0, false));
}

/// How a helper that ended before it greeted ended, in words, and whether one more start may pass (upstream
/// testHelperEndingOnceForAnotherReasonIsTriedAgain: its second end fails with its own words, not permanent): any
/// other exit is retried, 126, 127 and a setup reason never are.
#[test]
fn a_helper_ending_before_it_greets_says_why_and_whether_to_try_again() {
    let state = |exit, stderr: &str| State { exit: Some(exit), stderr: stderr.as_bytes().to_vec() };
    let cases = [
        (state(Exit::Status(1), "the login bus did not appear\n"), ("the helper stopped before it answered (exit status 1): the login bus did not appear".to_string(), true)),
        (state(Exit::Signal("KILL".into()), ""), ("the helper stopped before it answered".into(), true)),
        (state(Exit::Status(126), "Permission denied\n"), ("the helper's folder cannot run programs (noexec mount or policy), so the helper cannot start there".into(), false)),
        (state(Exit::Status(127), "sh: dispatch-helper: not found\n"), ("the helper could not be started: sh: dispatch-helper: not found".into(), false)),
        (state(Exit::Status(1), "dispatch-setup: unsafe folder dispatch\n"), ("could not start the helper: unsafe folder dispatch".into(), false)),
    ];
    assert_eq!(cases.iter().map(|(s, _)| stopped(s)).collect::<Vec<_>>(), cases.iter().map(|(_, w)| w.clone()).collect::<Vec<_>>());
}

/// A payload with no helper for the host's platform (upstream SSHBootstrapPolicyTests' unmarked bundle: the bundle
/// marker is gone, the payload names its platforms): after the probe, nothing is uploaded or started, and it says why.
#[test]
fn a_payload_without_the_hosts_platform_starts_nothing() {
    let mut fixture = Fixture::new(true);
    let name = fixture.params.payload[0].platform.clone();
    fixture.params.payload[0].platform = if name == "linux-x86_64" { "linux-aarch64" } else { "linux-x86_64" }.into();
    let error = fixture.run().unwrap_err();
    assert_eq!((error.kind(), error.to_string(), fixture.uploads(), fixture.cached.exists()),
        (io::ErrorKind::Unsupported, format!("no helper for {name} in the payload"), 0, false));
}

/// A transport whose host is this machine (in `root`): the command runs under /bin/sh, nothing between.
fn local(root: &std::path::Path) -> OpenSsh {
    let wrapper = root.join("local-ssh");
    crate::io::executable(&wrapper, b"#!/bin/sh\ntest \"$1\" != -G || exit 1\nfor argument do command=$argument; done\nexec /bin/sh -c \"$command\"\n");
    OpenSsh::new(vec![wrapper.to_str().unwrap().into()], "host".into(), Duration::ZERO).unwrap()
}

/// Upstream SSHBootstrapPolicyTests.testInputPaceStallsOnlyWithoutProgress (d48a6815, SSHInputPace): a stall is time
/// without progress while input is left; once the command took all of it, the stall watch is over.
#[test]
fn input_pace_stalls_only_without_progress() {
    let start = std::time::Instant::now();
    let second = |n: u64| start + Duration::from_secs(n);
    let mut pace = Pace { last: second(0), stall: Duration::from_secs(25) };
    assert_eq!((pace.left(second(24)).is_zero(), pace.left(second(25)).is_zero()), (false, true));
    pace.took(second(20));
    assert_eq!((pace.left(second(44)).is_zero(), pace.left(second(46)).is_zero()), (false, true));
    pace.took(second(10));
    assert!(pace.left(second(46)).is_zero(), "Progress never moves back");
    assert_eq!(tail(2_097_152), Duration::from_secs(542));
    let fixture = Fixture::new(true);
    let transport = local(&fixture.root);
    let (stop, stall, input) = (Stop::default(), Duration::from_secs(1), vec![b'a'; 65_536 * 8]);
    let paused = feed(&transport, "dd bs=65536 count=1 of=/dev/null 2>/dev/null; sleep 3; cat > /dev/null", &mut &input[..], &stop, stall, None).unwrap_err();
    assert_eq!((paused.kind(), paused.to_string()), (io::ErrorKind::TimedOut, "The helper upload stalled: ssh took none of it for 1 s.".into()));
    let taken = feed(&transport, "cat > /dev/null; sleep 2; echo done", &mut &input[..], &stop, stall, None).unwrap();
    assert_eq!(taken, (b"done\n".to_vec(), State { exit: Some(Exit::Status(0)), stderr: Vec::new() }));
}

/// Upstream SSHBootstrapPolicyTests.testUploadFailsOnStallNotOnTotalTime (d48a6815, SSHCommand.run's `stall`): an upload
/// is paced by what the command takes: a slow reader that keeps taking outlasts the stall, one that takes nothing fails
/// after it, saying so.
#[test]
fn an_upload_fails_on_stall_not_on_total_time() {
    let fixture = Fixture::new(true);
    let transport = local(&fixture.root);
    let (stop, input) = (Stop::default(), vec![b'a'; 65_536 * 2]);
    // Reads 8 KiB every 0.25 s: about 4 s in all, and 2 s for each 64 KiB the upload writes at once, both longer than the
    // 1 s stall, and than the 3 s tail that starts once it took everything (the pipe then holds 64 KiB at most: 2 s).
    let slow = feed(&transport, "i=0; while [ $i -lt 16 ]; do dd bs=8192 count=1 of=/dev/null 2>/dev/null; sleep 0.25; i=$((i + 1)); done; cat > /dev/null; echo done",
        &mut &input[..], &stop, Duration::from_secs(1), Some(Duration::from_secs(3))).unwrap();
    assert_eq!(slow, (b"done\n".to_vec(), State { exit: Some(Exit::Status(0)), stderr: Vec::new() }));
    let started = std::time::Instant::now();
    let stalled = feed(&transport, "exec sleep 30", &mut &input[..], &stop, Duration::from_secs(1), Some(Duration::from_secs(60))).unwrap_err();
    assert_eq!((stalled.kind(), stalled.to_string()), (io::ErrorKind::TimedOut, "The helper upload stalled: ssh took none of it for 1 s.".into()));
    assert!(started.elapsed() < Duration::from_secs(10));
}

/// Upstream SSHBootstrap.startHelper's deadline (d48a6815): the setup's steps share it. A step that would start after it
/// does not ("setup timed out"), one still running then ends as a timed-out command, not after `QUIET`; an upload is
/// paced by the link instead, and its time moves the deadline on.
#[test]
fn setup_steps_share_a_deadline_an_upload_moves_on() {
    let fixture = Fixture::new(true);
    let stop = Stop::default();
    let (probe, _) = run(&fixture.transport, PROBE, &[], &stop).unwrap();
    let probe = String::from_utf8_lossy(&probe).into_owned();
    let install = |fixture: &Fixture, within| install(&fixture.transport, &fixture.params, "local", "", &probe, &stop, &Deadline::new(within))
        .map(drop).map_err(|e| (e.kind(), e.to_string()));
    assert_eq!((install(&fixture, Duration::ZERO), fixture.uploads()), (Err((io::ErrorKind::TimedOut, "setup timed out".into())), 0));
    // An upload longer than the whole deadline (its `cat` starts after 3 s): the start after it still has its time.
    let cat = fixture.root.join("bin/cat");
    crate::io::executable(&cat, b"#!/bin/sh\nsleep 3\nPATH=/usr/bin:/bin exec cat \"$@\"\n");
    assert_eq!((install(&fixture, Duration::from_secs(2)), fixture.uploads()), (Ok(()), 1));
    // Each step that does not end (the fixture's `pause`), wherever it is in the setup: the start, the cache check, the
    // runtime folder's probe (after a home folder that cannot run programs).
    for stage in ["launch", "check", "runtime"] {
        let fixture = Fixture::new(true);
        if stage == "runtime" { std::fs::write(fixture.root.join("noexec"), "").unwrap(); }
        std::fs::write(fixture.root.join("pause"), stage).unwrap();
        let started = std::time::Instant::now();
        assert_eq!(install(&fixture, Duration::from_secs(1)), Err((io::ErrorKind::TimedOut, "SSH command cancelled or timed out.".into())), "{stage}");
        assert!(started.elapsed() < Duration::from_secs(10), "{stage}");
    }
}

/// Upstream SSHBootstrap.startHelper's greet (d48a6815): the helper's greeting waits for what is left of the setup's
/// deadline, which the start hands out with the channel, and ends in upstream's words (SSHTimeout.message, which the app
/// tells a slow link by); a start given a deadline already past (a second attempt with no time left) does not begin.
#[test]
fn the_greeting_waits_for_what_is_left_of_the_setup() {
    let fixture = Fixture::new(true);
    let (transport, stop, provider) = (local(&fixture.root), Stop::default(), crate::ssh::Provider::default());
    // A helper that never greets, and ends after the deadline (its channel's end is not why the wait ends).
    let params = SshOpenParams { server: Some("/bin/sleep 5 #".into()), ..Default::default() };
    let by = std::time::Instant::now() + Duration::from_secs(1);
    let (channel, _, at) = start(&transport, &params, "local", &[], &stop, &provider, Some(by)).unwrap().unwrap();
    assert_eq!(at, by);
    let started = std::time::Instant::now();
    let greeted = crate::parts::permission::ssh::authorize(&mut crate::relay::Remote::new(channel).unwrap(), Vec::new(), &stop, at).map(drop).map_err(|e| (e.kind(), e.to_string()));
    assert_eq!(greeted, Err((io::ErrorKind::TimedOut, "The remote operation timed out. Its outcome may be uncertain; it was not retried.".into())));
    assert!(started.elapsed() < Duration::from_secs(3));
    let again = start(&transport, &params, "local", &[], &stop, &provider, Some(at)).map(drop).map_err(|e| (e.kind(), e.to_string()));
    assert_eq!(again, Err((io::ErrorKind::TimedOut, "setup timed out".into())));
}

/// Upstream SSHBootstrap.startHelper's greet (2dc162c9: `guard remaining > .zero else { throw timedOut() }`): a greeting
/// that begins with none of the setup's time left gives up at once as the setup timing out, not as a wait that ran out.
#[test]
fn a_greeting_begun_after_the_setup_deadline_is_the_setup_timing_out() {
    let fixture = Fixture::new(true);
    let (transport, stop, provider) = (local(&fixture.root), Stop::default(), crate::ssh::Provider::default());
    let params = SshOpenParams { server: Some("/bin/sleep 5 #".into()), ..Default::default() };
    let (channel, _, at) = start(&transport, &params, "local", &[], &stop, &provider, Some(std::time::Instant::now() + Duration::from_millis(500))).unwrap().unwrap();
    std::thread::sleep(at.saturating_duration_since(std::time::Instant::now()));
    let started = std::time::Instant::now();
    let greeted = crate::parts::permission::ssh::authorize(&mut crate::relay::Remote::new(channel).unwrap(), Vec::new(), &stop, at).map(drop).map_err(|e| (e.kind(), e.to_string()));
    assert_eq!((greeted, started.elapsed() < Duration::from_secs(1)), (Err((io::ErrorKind::TimedOut, "setup timed out".into())), true));
}


/// A rejected exec is a bootstrap refusal on a live SSH connection, not a lost transport.
/// The caller keeps ordinary shells and reports the refusal, as upstream SSHDriverTests required.
#[test]
fn a_refused_platform_probe_keeps_the_failure_inside_the_open_connection() {
    let fixture = Fixture::new(true);
    std::fs::write(fixture.root.join("fail"), "probe").unwrap();
    let result = start(&fixture.transport, &fixture.params, "local", &[], &Stop::default(), &crate::ssh::Provider::default(), None);
    let reason = match result {
        Ok(Err(error)) => error.to_string(),
        Ok(Ok(_)) => panic!("a refused platform probe cannot start a helper"),
        Err(error) => panic!("the command ended, not the SSH connection: {error}"),
    };
    assert!(reason.contains("the host refused commands"), "{reason}");
    assert_eq!(fixture.uploads(), 0, "a refused probe never uploads");
}


/// Upstream's second noexec failure: both verified folders refuse execution; do not reinstall or hide its reason.
#[test]
fn a_home_and_runtime_that_cannot_run_programs_say_why_without_a_third_attempt() {
    let fixture = Fixture::new(true);
    std::fs::write(fixture.root.join("noexec"), "").unwrap();
    std::fs::write(fixture.root.join("run/noexec"), "").unwrap();
    let reason = fixture.run().unwrap_err().to_string();
    assert!(reason.contains("the runtime folder (XDG_RUNTIME_DIR) cannot run programs"), "{reason}");
    assert_eq!(fixture.uploads(), 2, "home and runtime once each");
    assert_eq!(fixture.run().unwrap_err().to_string(), reason);
    assert_eq!(fixture.uploads(), 2, "verified non-executable files are not uploaded again");
}

/// The iPhone's setup (its in-process ssh), as upstream's (5c2a590 SSHHostSessionDriver.establish/helper, SSHDriverTests
/// testADisconnectWhileTheHelperStartsGoesNoFurther, testAFinalEndWhileTheHelperStartsIsFinal): a launch from the cache
/// whose connection was lost is a loss to reconnect from, not a cache miss: no probe, no upload, nothing more runs on the
/// host for it. Ours runs each step on a connection of its own (helper/ssh transport.rs `exec`), so that step's lost
/// channel is its lost connection.
#[test]
fn a_cached_start_whose_connection_was_lost_goes_no_further() {
    let mut fixture = Fixture::new(true);
    fixture.params.transport = messages::api::SshTransport::Swift(messages::api::SshTransportSwift {
        port: None, user: String::new(), identity: Vec::new(), known: Vec::new(), credentials: None });
    fixture.run().unwrap();
    let (before, uploads) = (fixture.stages().len(), fixture.uploads());
    // The same host, its connection lost (ssh's 255) once the start command is sent.
    let wrapper = fixture.root.join("lose-ssh");
    crate::io::executable(&wrapper, format!("#!/bin/sh\nfor argument do command=$argument; done\ncase \"$command\" in *DISPATCH_START*) exit 255;; esac\nexec {} \"$@\"\n",
        quote(fixture.root.join("ssh").to_str().unwrap())).as_bytes());
    let transport = OpenSsh::new(vec![wrapper.to_str().unwrap().into()], "host".into(), Duration::ZERO).unwrap();
    let started = start(&transport, &fixture.params, "local", &[], &Stop::default(), &crate::ssh::Provider::default(), None);
    let error = match started { Err(error) => error, Ok(Err(why)) => panic!("a lost connection is no reason to go without the helper: {why}"), Ok(Ok(_)) => panic!("nothing started") };
    assert_eq!((error.kind(), fixture.stages()[before..].to_vec(), fixture.uploads()), (io::ErrorKind::ConnectionAborted, Vec::<String>::new(), uploads), "{error}");
}

/// A disconnect (the opening cancelled) while the cached helper starts ends the setup there: no full bootstrap after
/// the launch from the cache (upstream 5c2a590 testADisconnectWhileTheHelperStartsGoesNoFurther).
#[test]
fn a_cancel_while_the_cached_helper_starts_goes_no_further() {
    use std::os::{fd::OwnedFd, unix::net::UnixStream};
    let mut fixture = Fixture::new(true);
    fixture.params.transport = messages::api::SshTransport::Swift(messages::api::SshTransportSwift {
        port: None, user: String::new(), identity: Vec::new(), known: Vec::new(), credentials: None });
    fixture.run().unwrap();
    let before = fixture.stages().len();
    std::fs::write(fixture.root.join("pause"), "launch").unwrap();
    let (control, cancel) = UnixStream::pair().unwrap();
    let stop = Stop(vec![OwnedFd::from(control)]);
    let started = std::thread::scope(|scope| {
        let worker = scope.spawn(|| start(&fixture.transport, &fixture.params, "local", &[], &stop, &crate::ssh::Provider::default(), None).map(|started| started.map(drop)));
        for _ in 0..1000 { if fixture.root.join("ready").exists() { break } std::thread::sleep(Duration::from_millis(10)); }
        drop(cancel);
        worker.join().unwrap()
    });
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!((started.map_err(|e| e.kind()).err(), fixture.stages()[before..].to_vec()), (Some(io::ErrorKind::Interrupted), vec!["launch".to_string()]));
}

/// How a setup step whose channel ended without a status ended (upstream 5c2a590 establish): its connection's end for
/// good (a host key changed at a key re-exchange) is a refusal, which ssh.open says as one and the app does not retry;
/// a lost connection is a loss to reconnect from; a cancel the cancel. A status or a signal is the command's own end.
#[test]
fn a_step_that_ended_with_its_connection_says_how() {
    let state = |exit, stderr: &str| State { exit: Some(exit), stderr: stderr.as_bytes().to_vec() };
    let said = |state: State| lost(&state, "helper's start").map(|e| (e.kind(), e.to_string()));
    let changed = "The host key changed during the connection (the server presented a different host key at a key re-exchange). Connect again to check it against the trusted key.";
    assert_eq!(said(state(Exit::Refused, changed)), Some((io::ErrorKind::PermissionDenied, changed.into())));
    assert_eq!(said(state(Exit::Refused, "")), Some((io::ErrorKind::PermissionDenied, "the host key changed during the helper's start".into())));
    assert_eq!(said(state(Exit::Lost, "")), Some((io::ErrorKind::ConnectionAborted, "the SSH connection ended during the helper's start".into())));
    assert_eq!(said(state(Exit::Cancelled, "")).map(|(kind, _)| kind), Some(io::ErrorKind::Interrupted));
    assert_eq!((said(state(Exit::Status(3), "")), said(state(Exit::Signal("KILL".into()), ""))), (None, None));
}

thread_local! {
    pub(super) static IDENTITY_WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Alternate names of one file share its expanded identity, but the bytes, filesystem
/// version and raw/gzip interpretation still determine what goes to the host.
#[test]
fn payload_aliases_do_not_repeat_identity_work() {
    // Two same-size gzip members ("first" and "other").
    const FIRST: &[u8] = &[31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 75, 203, 44, 42, 46, 1, 0, 87, 238, 113, 146, 5, 0, 0, 0];
    const OTHER: &[u8] = &[31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 203, 47, 201, 72, 45, 2, 0, 32, 53, 88, 217, 5, 0, 0, 0];
    let fixture = Fixture::new(true);
    let source = fixture.root.join("payload.gz");
    let symlink = fixture.root.join("symlink.gz");
    let hardlink = fixture.root.join("hardlink.gz");
    let raw = fixture.root.join("payload.raw");
    std::fs::write(&source, FIRST).unwrap();
    std::os::unix::fs::symlink(&source, &symlink).unwrap();
    std::fs::hard_link(&source, &hardlink).unwrap();
    std::fs::hard_link(&source, &raw).unwrap();
    let stamp = |path: &Path, seconds| {
        std::fs::OpenOptions::new().write(true).open(path).unwrap().set_times(
            std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(seconds))
        ).unwrap();
    };
    let expected = |bytes: &[u8]| (bytes.len(), messages::sha256::hash(bytes).iter().map(|b| format!("{b:02x}")).collect::<String>());
    IDENTITY_WORK.set(0);
    stamp(&source, 100);
    for path in [&source, &symlink, &hardlink, &source.clone()] {
        assert_eq!(identity(path).unwrap(), expected(b"first"));
    }
    let aliases = IDENTITY_WORK.get();

    std::fs::write(&source, OTHER).unwrap();
    stamp(&source, 200);
    assert_eq!(identity(&hardlink).unwrap(), expected(b"other"));
    let changed = IDENTITY_WORK.get();

    stamp(&source, 300);
    assert_eq!(identity(&symlink).unwrap(), expected(b"other"));
    let restamped = IDENTITY_WORK.get();

    assert_eq!(identity(&raw).unwrap(), expected(OTHER));
    assert_eq!(identity(&source).unwrap(), expected(b"other"));
    assert_eq!([aliases, changed, restamped, IDENTITY_WORK.get()], [1, 2, 3, 4],
        "one expansion+hash for aliases; new work for changed bytes, mtime and decoding format");
}

/// The start script's variables are plain text: a name that is a shell name and a value with no quote, backslash or
/// control character export as they are; anything else is refused, never spliced into the script.
#[test]
fn start_variables_are_plain_text_or_refused() {
    assert_eq!(exported("DISPATCH_HEARTBEAT", "1").unwrap(), "export DISPATCH_HEARTBEAT='1'\n");
    assert_eq!(exported("_X1", "a b/c:d").unwrap(), "export _X1='a b/c:d'\n");
    for (name, value) in [("A", "it's"), ("A", "back\\slash"), ("A", "line\nbreak"), ("A", "\x1b"), ("1A", "x"), ("A B", "x"), ("A;B", "x"), ("", "x")] {
        assert_eq!(exported(name, value).map_err(|e| e.kind()), Err(io::ErrorKind::InvalidInput), "{name:?}={value:?}");
    }
}

#[test]
fn ready_stdout_obeys_setup_limits_and_cancellation() {
    let mut input = File::open("/dev/zero").unwrap();
    let stop = Stop::default();
    assert_eq!(until(&mut input, &stop, Some(std::time::Instant::now())).unwrap_err().kind(), io::ErrorKind::TimedOut);
    let (reader, writer) = std::os::unix::net::UnixStream::pair().unwrap();
    drop(writer);
    assert_eq!(until(&mut input, &Stop(vec![reader.into()]), None).unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert_eq!(until(&mut input, &stop, None).unwrap_err().kind(), io::ErrorKind::InvalidData);
    let mut said = Vec::new();
    for _ in 0..STDOUT_LIMIT / 2 { capture_line(&mut said, "x").unwrap(); }
    assert!(capture_line(&mut said, "").is_err());
    assert_eq!(said.len(), STDOUT_LIMIT);
}

#[test]
fn setup_diagnostics_cannot_send_terminal_controls() {
    let state = State { exit: None, stderr: b"error\x1b]52;c;bad\x07\r\n\x7f".to_vec() };
    assert!(!stopped(&state).0.chars().any(char::is_control));
    for stdout in [&b""[..], b"dispatch-setup: bad\x1b[2J\xc2\x9b31m\n"] {
        let message = failed("setup", stdout, &state).to_string();
        assert!(message.contains("bad") && !message.chars().any(char::is_control));
    }
}
