use super::*;

#[test]
fn a_uuid_is_written_as_lowercase_hex_groups() {
    let bytes = [0xd9, 0x64, 0xe8, 0x27, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98];
    assert_eq!(format_uuid(&bytes), "d964e827-0123-4567-89ab-cdeffedcba98");
}

#[cfg(target_os = "macos")]
#[test]
fn the_mac_identity_is_the_platform_uuid_not_the_kernels() {
    let host = platform_uuid().unwrap();
    assert_eq!(host.len(), 36);
    assert!(host.chars().all(|c| c == '-' || c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    let kernel = sysctl_text_bytes(c"kern.uuid", 256).unwrap();
    assert_ne!(host, String::from_utf8_lossy(&kernel).trim_end_matches('\0').to_ascii_lowercase());
}

/// A process's identity (pid, executable, start, its account and parent) holds while its terminal's foreground group
/// moves: a server keeps the terminal it started on, whose foreground changes with every command typed there. Another start, account or parent is another process (a reused pid).
#[test]
fn an_identity_holds_while_its_terminals_foreground_moves() {
    let first = Snapshot { process: SshProcess { pid: 7, executable: "/bin/tmux".into(), seconds: 1, microseconds: 2 }, tty: 3, group: 7, foreground: 9, parent: 1, uid: 501 };
    let changed: [fn(&mut Snapshot); 6] = [
        |s| s.foreground = 10, |s| s.group = 8, |s| s.tty = 4,
        |s| s.process.seconds = 5, |s| s.parent = 2, |s| s.uid = 502,
    ];
    let got = changed.map(|change| {
        let mut second = first.clone();
        change(&mut second);
        let mut samples = [first.clone(), second].into_iter();
        snapshot_with(7, |_| Ok(samples.next().unwrap()), || Ok(501)).map(|s| s.process).map_err(|e| e.kind())
    });
    let same = Ok(first.process.clone());
    assert_eq!(got, [same.clone(), same.clone(), same, Err(io::ErrorKind::NotFound), Err(io::ErrorKind::NotFound), Err(io::ErrorKind::NotFound)]);
}

/// An ancestry walk is of the same processes, sampled twice each: a shell between the process and its owner runs the
/// commands typed there, so its terminal's foreground moves while it is walked (the hook owner's). Only another process breaks the walk.
#[test]
fn an_ancestry_walk_holds_while_foregrounds_move() {
    let process = |pid: u32, parent: u32| Snapshot { process: SshProcess { pid, executable: "/bin/zsh".into(), seconds: pid.into(), microseconds: 0 }, tty: 3, group: pid as i32, foreground: 0, parent, uid: 501 };
    let chain = [process(9, 8), process(8, 7), process(7, 1)];
    let walk = |moved: fn(&mut Snapshot, u32)| {
        let mut calls = 0;
        descendant_with(&chain[0].process, &chain[2].process, 501, |pid| {
            calls += 1;
            let mut sample = chain.iter().find(|s| s.process.pid == pid).cloned().ok_or(io::ErrorKind::NotFound)?;
            moved(&mut sample, calls);
            Ok(sample)
        }).map_err(|e| e.kind())
    };
    assert_eq!([walk(|s, calls| s.foreground = calls as i32), walk(|s, calls| if calls > 3 { s.process.seconds += 1 })], [Ok(true), Err(io::ErrorKind::NotFound)]);
}

/// A launcher whose build was deleted while it runs (`~/.dispatch` removed, then a new connection) still links its agent to
/// the pane's shell, under a name no check of a program takes for it.
#[test]
fn a_process_whose_executable_was_deleted_still_links_its_child() {
    let folder = std::env::temp_dir().join(format!("dispatch-deleted-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    // Copied, not linked, on Linux too: the path is gone, whatever else names the file.
    let program = folder.join("launcher");
    std::fs::copy(stand_in(&folder, "whole"), &program).unwrap();
    let marker = folder.join("launcher.stand-in");
    std::fs::write(&marker, b"").unwrap();
    let ready = folder.join("ready");
    let mut child = std::process::Command::new(&program).env("STAND_IN_READY", &ready).stdin(std::process::Stdio::null()).spawn().unwrap();
    let started = std::time::Instant::now();
    while !ready.exists() {
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "the launcher did not start");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let before = spawned(child.id());
    assert_eq!(before.executable, program.canonicalize().unwrap().to_string_lossy());
    let (own, agent) = (snapshot(std::process::id()).unwrap(), SshProcess { pid: 2_000_000, executable: "/opt/claude".into(), seconds: 1, microseconds: 0 });
    std::fs::remove_file(&program).unwrap();
    let after = raw(child.id());
    // The agent is the launcher's child: its own sample is made up, the launcher's and the shell's are the system's.
    let linked = descendant_with(&agent, &own.process, uid(), |pid| if pid == agent.pid {
        Ok(Snapshot { process: agent.clone(), tty: 0, group: 0, foreground: 0, parent: child.id(), uid: uid() })
    } else { raw(pid) });
    child.kill().unwrap();
    child.wait().unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
    let after = after.unwrap().process;
    assert!(after.executable.ends_with("/launcher (deleted)"), "{}", after.executable);
    assert_eq!((after.pid, after.seconds, after.microseconds), (before.pid, before.seconds, before.microseconds));
    assert!(linked.unwrap());
}

/// The shared table has this process with its parent and terminal as its full sample says, and callers close together
/// share one walk of the process table.
#[test]
fn the_shared_table_rows_match_full_samples_and_are_shared() {
    let own=std::process::id();let sample=snapshot(own).unwrap();
    let at=std::time::Instant::now();let first=table().unwrap();let again=table().unwrap();let shared=at.elapsed()<std::time::Duration::from_millis(50);
    let row=first.iter().find(|row|row.pid==own).copied().unwrap();
    assert_eq!((row.parent,row.tty),(sample.parent,sample.tty));
    // A loaded host can take longer than the window between the two asks; only a quick pair must share.
    assert!(!shared||std::sync::Arc::ptr_eq(&first,&again),"a second ask within the freshness window reuses the walk");
}

/// A terminal's foreground is looked for among the processes the shared table puts on that terminal: its members are
/// there (a foreground group's controlling terminal is its session's), and a process of this account elsewhere is never
/// sampled. Before, each sample of an idle shell's pane snapshotted every process on the host (534 processes:
/// the helper at 60-110% CPU). The recorded candidates are what the walk then sampled.
#[cfg(feature = "capture")]
#[test]
fn a_terminals_foreground_samples_only_the_processes_on_it() {
    let (master, path) = interop::sys::pty().unwrap();
    let side = || interop::sys::terminal(&path).unwrap();
    let mut command = std::process::Command::new("sleep");
    command.arg("30").stdin(side()).stdout(side()).stderr(side());
    let mut child = interop::sys::controlled(&mut command).spawn().unwrap();
    let mut elsewhere = std::process::Command::new("sleep").arg("30").spawn().unwrap();
    let fd = crate::io::Descriptor::Live(std::os::fd::AsRawFd::as_raw_fd(&master));
    let tape = crate::tape::Tape::record();
    let observed = observed::Observed::new(tape.clone(), "test/foreground".into());
    let mut members = Vec::new();
    for _ in 0..100 {
        members = observed.foreground(&fd, Some(std::path::Path::new(&path))).unwrap_or_default();
        if !members.is_empty() { break }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let candidates = tape.take().into_iter().filter(|row| row.op == "pids").last().map(|row| {
        let owned = crate::value::read(&row.output).unwrap();
        crate::value::view(&owned).array().unwrap().map(|pid| pid.unsigned().unwrap() as u32).collect::<Vec<_>>()
    }).unwrap();
    let (on, off) = (child.id(), elsewhere.id());
    let _ = (child.kill(), elsewhere.kill(), child.wait(), elsewhere.wait());
    assert_eq!(members.iter().map(|program| (program.pid, program.name.as_str())).collect::<Vec<_>>(), [(on, "sleep")]);
    assert!(candidates.contains(&on) && !candidates.contains(&off), "candidates {candidates:?}: the terminal's {on}, not {off}");
    use std::os::unix::fs::MetadataExt;
    let tty = std::fs::metadata(&path).unwrap().rdev() as u32 as u64;
    assert!(candidates.iter().all(|pid| snapshot(*pid).map_or(true, |sample| sample.tty == tty)), "only the terminal's processes");
}

/// 0.1.9 dispatch/features.test.rs login_home: passwd home stays authoritative; an equivalent or unsafe HOME is absent.
#[test]
fn login_home_is_reported_only_when_it_differs_from_the_passwd_home() {
    use std::path::Path;
    assert_eq!(login_home("/home/u",Some(Path::new("/data/u"))).as_deref(),Some("/data/u"));
    for path in [Some("/home/u"),Some("/home/u/"),Some("relative"),Some("/"),Some("///"),Some("/bad\0home"),None] {
        assert_eq!(login_home("/home/u",path.map(Path::new)),None);
    }
}

/// What `ssh::session_environment_of` (ssh/login.rs) can read on a Mac: another process's environment, but on macOS 27
/// none of a platform binary's. A login Dispatch only observes is `/usr/bin/ssh` itself, and the shell that started it is
/// one too (`/bin/zsh`): such a login has no SendEnv values to resume with (docs/integrations.md, SSH). Dispatch's own
/// wrapper (`dispatch-helper ssh`, as this test binary, not a platform binary) shows its own. When this fails on a newer
/// macOS, those values can be read again and the limit in the docs can go.
#[cfg(target_os = "macos")]
#[test]
fn macos_27_shows_no_other_process_a_platform_binarys_environment() {
    let version = String::from_utf8_lossy(&sysctl_text_bytes(c"kern.osproductversion", 64).unwrap()).trim_end_matches('\0').to_owned();
    if version.split('.').next().and_then(|major| major.parse::<u32>().ok()).is_none_or(|major| major < 27) { return; }
    // What the kernel reports is a process's environment as it was started (as a launcher's, its terminal's then).
    let own = identity(std::process::id()).unwrap();
    let home = std::env::var_os("HOME").expect("a test runs with HOME");
    assert_eq!(variables_matching(&own, |name| name == "HOME").unwrap().get("HOME").map(Vec::as_slice), Some(home.as_encoded_bytes()));
    let named = |name: &str| name == "DISPATCH_PROBE_VALUE";
    let started = [
        std::process::Command::new("/usr/bin/ssh").args(["-F", "/dev/null", "-o", "BatchMode=yes", "-o", "ProxyCommand=/bin/sleep 30", "probe.invalid"]),
        std::process::Command::new("/bin/zsh").args(["-f", "-c", "/bin/sleep 30; :"]),
    ].map(|command| command.env("DISPATCH_PROBE_VALUE", "probe").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null()).spawn().unwrap());
    for mut child in started {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let process = loop {
            if let Ok(process) = identity(child.id()) && process.executable.starts_with('/') { break process }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        let seen = variables_matching(&process, named);
        let _ = child.kill(); let _ = child.wait();
        assert!(seen.unwrap().is_empty(), "{} shows its environment again", process.executable);
    }
}

/// A test's helper (cargo's environment: DISPATCH_TEST_ROOT, a scratch HOME) has its scratch home, and refuses, loudly,
/// to write in the account's own home, however the path is spelled.
#[test]
fn a_test_helper_never_writes_the_accounts_home() {
    let home = home().unwrap();
    assert!(test_root().is_some() && !holds_account(&home), "{}", home.display());
    assert!(contained(&home.join(".codex/hooks.json")).is_ok());
    let account = passwd_home().unwrap();
    for path in [account.join(".codex/hooks.json"), account.join(".claude/settings.json"), home.join(home.strip_prefix(&account).map_or_else(|_| std::path::PathBuf::new(), |inside| inside.components().map(|_| "..").collect())).join(".pi/agent")] {
        assert_eq!(contained(&path).map_err(|error| error.kind()), Err(io::ErrorKind::PermissionDenied), "{}", path.display());
    }
}
