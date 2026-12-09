use super::*;

#[cfg(target_os = "linux")]
fn name() -> String {
    std::thread::current().name().unwrap().to_owned()
}

#[cfg(target_os = "linux")]
fn passed(output: &Output) {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    assert!(output.status.success(), "{}\n{}\n{}", output.status, text(&output.stdout), text(&output.stderr));
}

#[cfg(target_os = "linux")]
/// What a test sees of its world: environment, identity and capabilities, account, host, machine, /tmp (whether it is a
/// link, what it holds, whether the run's own files can be hard-linked into it), processes,
/// and its root: its own programs as the helper's trust check sees them (the owner, and the group and other write bits,
/// of each and of every directory up to "/"), whether the host's programs can be written.
fn world() -> String {
    let read = |path: &str| std::fs::read_to_string(path).unwrap();
    // TMPDIR names the namespace's /tmp by the run's own path: the same directory.
    let same = |path: &str| std::fs::metadata(path).map(|m| std::os::unix::fs::MetadataExt::ino(&m)).ok() == std::fs::metadata("/tmp").map(|m| std::os::unix::fs::MetadataExt::ino(&m)).ok();
    let mut environment: Vec<(String, String)> = std::env::vars()
        .map(|(name, value)| if name == "TMPDIR" && same(&value) { (name, "the namespace's /tmp".into()) } else { (name, value) }).collect();
    environment.sort();
    let status: Vec<String> = read("/proc/self/status").lines().filter(|line| ["Uid:", "Gid:", "CapEff:"].iter().any(|key| line.starts_with(key))).map(String::from).collect();
    let mut tmp: Vec<String> = std::fs::read_dir("/tmp").unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    tmp.sort();
    let linked = std::fs::hard_link(std::env::current_exe().unwrap(), "/tmp/dispatch-isolation-link").map_err(|error| error.kind());
    let _ = std::fs::remove_file("/tmp/dispatch-isolation-link");
    let tmp = (std::fs::symlink_metadata("/tmp").unwrap().is_symlink(), tmp, linked);
    let mut processes: Vec<String> = std::fs::read_dir("/proc").unwrap()
        .filter_map(|entry| entry.unwrap().file_name().to_str()?.parse::<u32>().ok())
        .map(|pid| read(&format!("/proc/{pid}/comm"))).collect();
    processes.sort();
    let held = |path: &std::path::Path| path.ancestors().map(|path| {
        let metadata = std::fs::metadata(path).unwrap();
        (std::os::unix::fs::MetadataExt::uid(&metadata), std::os::unix::fs::MetadataExt::mode(&metadata) & 0o022)
    }).collect::<Vec<_>>();
    let mut programs: Vec<(String, Vec<(u32, u32)>)> = std::fs::read_dir("/own/bin").unwrap()
        .map(|entry| entry.unwrap()).map(|entry| (entry.file_name().into_string().unwrap(), held(&entry.path()))).collect();
    programs.sort();
    let written = std::fs::write("/usr/dispatch-isolation-probe", b"").map_err(|error| error.kind());
    format!("{:?}", (environment, status, read("/etc/passwd"), read("/etc/group"), read("/proc/sys/kernel/hostname"), read("/etc/hostname"),
        read("/etc/machine-id"), read("/proc/sys/kernel/random/boot_id"), tmp, processes, (programs, written)))
}

#[cfg(target_os = "linux")]
#[test]
fn a_test_runs_in_the_beds_world() {
    if inside() {
        // A line of its own: run on one test thread, libtest writes "test NAME ... " before the test's output.
        return println!("\nworld {}", world());
    }
    let output = namespace(|command| {
        command.args(["--exact", &name(), "--nocapture"]).env(OWNER, name());
    });
    passed(&output);
    let seen = String::from_utf8(output.stdout).unwrap().lines().find_map(|line| line.strip_prefix("world ").map(String::from));
    // The run's RUST_, DISPATCH_ and MALLOC_ settings pass, and its PATH after the namespace's own programs and the pinned
    // tmux and herdr; nothing else of the caller (HOME, USER, TMPDIR, TMUX_TMPDIR, cargo's own) does.
    let path = format!("{}:{}", tools().display(), std::env::var("PATH").unwrap());
    let mut environment: Vec<(String, String)> = std::env::vars()
        .filter(|(name, _)| ["RUST_", "DISPATCH_", "MALLOC_"].iter().any(|prefix| name.starts_with(prefix)))
        .chain([("PATH", format!("/own/bin:{path}").as_str()), ("HOME", "/tmp/home"), ("USER", "user"), ("LOGNAME", "user"), ("SHELL", "/bin/bash"), ("TMPDIR", "the namespace's /tmp"), ("TZ", "UTC"),
            ("LANG", "en_US.UTF-8"), (OWNER, &name())]
            .map(|(name, value)| (name.to_owned(), value.to_owned())))
        .collect();
    environment.sort();
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let id = |key: &str| status.lines().find(|line| line.starts_with(key)).unwrap().to_owned();
    let (uid, gid) = (id("Uid:"), id("Gid:"));
    let number = |line: &str| line.split_whitespace().nth(1).unwrap().to_owned();
    let comm = std::fs::read_to_string("/proc/self/comm").unwrap();
    let mut processes = vec!["python3\n".to_owned(), comm];
    processes.sort();
    // The copies of what the run's PATH has of the trusted programs are this account's and no other's to replace, up to
    // "/" (/own/bin/NAME, /own/bin, /own, /); the host's programs are read-only.
    let uid_number: u32 = number(&uid).parse().unwrap();
    let mut programs: Vec<(String, Vec<(u32, u32)>)> = TRUSTED.iter().filter(|name| std::env::split_paths(&path).any(|dir| dir.join(name).is_file()))
        .map(|name| (name.to_string(), vec![(uid_number, 0); 4])).collect();
    programs.sort();
    let expected = format!("{:?}", (environment, vec![uid.clone(), gid.clone(), "CapEff:\t0000000000000000".to_owned()],
        format!("user:x:{}:{}:user:/tmp/home:/bin/bash\n", number(&uid), number(&gid)), format!("user:x:{}:\n", number(&gid)),
        "hostname\n", "hostname\n", "00000000000000000000000000000001\n", "00000000-0000-0000-0000-000000000001\n", (false, vec!["home"], Err::<(), _>(std::io::ErrorKind::CrossesDevices)), processes,
        (programs, Err::<(), _>(std::io::ErrorKind::ReadOnlyFilesystem))));
    assert_eq!(seen, Some(expected));
}

/// Raw UDP captures include rejected packets: each run needs its own loopback, away from other viewers.
#[cfg(target_os = "linux")]
#[test]
fn a_namespace_has_its_own_loopback() {
    use std::net::UdpSocket;
    const ADDRESS: &str = "DISPATCH_ISOLATION_ADDRESS";
    if let Some(address) = std::env::var_os(ADDRESS) {
        // The caller holds this address on the host's loopback.
        let address = address.to_str().unwrap();
        let socket = UdpSocket::bind(address).unwrap();
        socket.send_to(b"private loopback", address).unwrap();
        let mut bytes = [0; 32];
        let (size, peer) = socket.recv_from(&mut bytes).unwrap();
        return assert_eq!((&bytes[..size], peer), (b"private loopback".as_slice(), socket.local_addr().unwrap()));
    }
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    passed(&namespace(|command| {
        command.args(["--exact", &name(), "--nocapture"]).env(ADDRESS, socket.local_addr().unwrap().to_string());
    }));
}

#[cfg(target_os = "linux")]
#[test]
fn processes_a_test_leaves_end_with_it() {
    const MARKER: &str = "DISPATCH_ISOLATION_MARKER";
    if let Some(marker) = std::env::var_os(MARKER) {
        // Detached, never waited for: the test ends while it runs.
        let child = Command::new("/bin/sh").args(["-c", "sleep 3600"]).arg(marker).spawn().unwrap();
        return std::mem::forget(child);
    }
    let marker = format!("dispatch-isolation-left-{}", std::process::id());
    passed(&namespace(|command| {
        command.args(["--exact", &name(), "--nocapture"]).env(MARKER, &marker);
    }));
    let left: Vec<u32> = std::fs::read_dir("/proc").unwrap()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|line| line.split(|byte| *byte == 0).any(|arg| arg == marker.as_bytes())))
        .collect();
    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    // A failure must not leave them running on the host.
    for pid in &left {
        // SAFETY: plain libc call on a pid read just now.
        unsafe { kill(*pid as i32, 9) };
    }
    assert_eq!(left, Vec::<u32>::new());
}

#[cfg(target_os = "linux")]
#[test]
fn a_failure_inside_fails_the_caller() {
    if inside() {
        panic!("failed inside");
    }
    assert!(std::panic::catch_unwind(isolated).is_err());
}

/// Off Linux a test runs as it is (no namespaces: unshare is Linux's): `isolated` runs nothing again, and sockets go to
/// the run's DISPATCH_TEST_ROOT.
#[cfg(not(target_os = "linux"))]
#[test]
fn elsewhere_a_test_runs_as_it_is() {
    assert!(!inside());
    assert!(!isolated());
    let root = std::env::var_os("DISPATCH_TEST_ROOT").map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    assert_eq!(sockets(), root);
    assert!(root.is_dir());
}
