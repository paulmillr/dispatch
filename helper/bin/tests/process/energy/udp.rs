//! What a host route over UDP costs while bulk data crosses it (docs/benchmarks.md, "A host over UDP under bulk
//! data"): a measurement, run by name with `--ignored`. The host is this Mac through the ssh fixture (`fixture`), its
//! helper the one under test; every helper of the fixture is measured by its process (`proc_pid_rusage`).
use super::*;
use std::os::unix::ffi::OsStrExt;

unsafe extern "C" { fn proc_listallpids(buffer: *mut i32, size: i32) -> i32; fn proc_pidpath(pid: i32, buffer: *mut u8, size: u32) -> i32; }

/// The processes running `helper`, by pid.
fn helpers(helper: &std::path::Path) -> Vec<u32> {
    let mut pids = vec![0i32; 8192];
    let n = unsafe { proc_listallpids(pids.as_mut_ptr(), (pids.len() * 4) as i32) }.max(0) as usize;
    pids[..n.min(pids.len())].iter().filter(|pid| **pid > 0).filter(|pid| {
        let mut path = [0u8; 4096];
        let len = unsafe { proc_pidpath(**pid, path.as_mut_ptr(), path.len() as u32) };
        len > 0 && std::path::Path::new(std::str::from_utf8(&path[..len as usize]).unwrap_or("")) == helper
    }).map(|pid| *pid as u32).collect()
}

/// A helper process's subcommand (`local`, `ssh`: the viewer, `udp`: the host's server).
fn arguments(pid: u32) -> String {
    let out = Command::new("/bin/ps").args(["-o", "command=", "-p", &pid.to_string()]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).split_whitespace().nth(1).unwrap_or("").to_owned()
}

/// A shaped path between the viewer and the host's UDP server, in this process (no root needed): the viewer sends to
/// `front` ([::1]), the server is at `server` (127.0.0.1, the same port); each way a bottleneck of `rate` bytes a second
/// (0: none) holding at most 1000 datagrams, then `delay` ms, as netem shapes the bed's links.
struct Shaper { stop: std::sync::Arc<std::sync::atomic::AtomicBool>, thread: Option<std::thread::JoinHandle<()>> }

impl Shaper {
    fn start(front: std::net::UdpSocket, server: std::net::SocketAddr, delay: u64, rate: u64) -> Shaper {
        use std::{collections::{BTreeMap, VecDeque}, net::{SocketAddr, UdpSocket}};
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done = stop.clone();
        let thread = std::thread::spawn(move || {
            let back = UdpSocket::bind("127.0.0.1:0").unwrap();
            front.set_nonblocking(true).unwrap();
            back.set_nonblocking(true).unwrap();
            let start = Instant::now();
            let micros = || start.elapsed().as_micros() as u64;
            let mut viewer: Option<SocketAddr> = None;
            // Per way (0: to the server, 1: to the viewer): when its bottleneck is free, what waits there (µs).
            let (mut free, mut queued) = ([0u64; 2], [VecDeque::<u64>::new(), VecDeque::new()]);
            let mut flying: BTreeMap<(u64, u64), (usize, Vec<u8>)> = BTreeMap::new();
            let (mut serial, mut buffer) = (0u64, vec![0u8; 65_536]);
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                let now = micros();
                while let Some(entry) = flying.first_entry().filter(|e| e.key().0 <= now) {
                    let (way, datagram) = entry.remove();
                    let _ = if way == 0 { back.send_to(&datagram, server) } else { viewer.map_or(Ok(0), |to| front.send_to(&datagram, to)) };
                }
                let wait = flying.keys().next().map_or(10, |(at, _)| (at.saturating_sub(now) / 1000).min(10));
                io::wait(&[(front.as_raw_fd(), false), (back.as_raw_fd(), false)], Some(wait));
                for (way, socket) in [(0usize, &front), (1, &back)] {
                    while let Ok((n, from)) = socket.recv_from(&mut buffer) {
                        if way == 0 { viewer = Some(from) }
                        let now = micros();
                        let mut leaves = now;
                        if rate > 0 {
                            queued[way].retain(|at| *at > now);
                            if queued[way].len() >= 1000 { continue }
                            free[way] = free[way].max(now) + n as u64 * 1_000_000 / rate;
                            leaves = free[way];
                            queued[way].push_back(leaves);
                        }
                        serial += 1;
                        flying.insert((leaves + delay * 1000, serial), (way, buffer[..n].to_vec()));
                    }
                }
            }
        });
        Shaper { stop, thread: Some(thread) }
    }
}

impl Drop for Shaper {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(thread) = self.thread.take() { let _ = thread.join(); }
    }
}

fn call_on(app: &mut App, route: u64, call: u64, part: u16, command: u16, params: Vec<u8>) {
    let mut frame = Vec::new();
    messages::wire::sized(&mut frame, |out| Envelope::Call(EnvelopeCall { route, call, part, command, params }).write(out));
    app.input.as_mut().unwrap().write_all(&frame).unwrap();
}

/// Waits for call `call`'s result, reading (and dropping) everything else, at most 10 minutes.
fn finished(app: &mut App, call: u64) -> Outcome {
    let start = Instant::now();
    loop {
        if let Some(at) = app.records.iter().position(|e| matches!(e, Envelope::Result(r) if r.call == call)) {
            let Some(Envelope::Result(r)) = app.records.remove(at) else { unreachable!() };
            return r.outcome;
        }
        app.records.clear();
        assert!(start.elapsed() < Duration::from_secs(600), "call {call} unanswered");
        if !io::wait(&[(app.output.as_raw_fd(), false)], Some(100))[0].0 { continue }
        let mut bytes = [0; 1 << 16];
        let n = match app.output.read(&mut bytes) {
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => continue,
            n => n.unwrap(),
        };
        assert_ne!(n, 0, "helper ended: {}", std::fs::read_to_string(app.root.join("helper.log")).unwrap());
        // An app that says what it took (its link paced: `App::heartbeat`) says it after each read, as `App::take` does.
        if let Some(received) = app.received { app.heartbeat(received + n as u64); }
        app.bytes.extend_from_slice(&bytes[..n]);
        app.records.extend(envelopes(&mut app.bytes).unwrap());
    }
}

/// Opens a host on UDP through the ssh fixture, at `address` (the host's name ssh resolves): its route.
fn udp_host(app: &mut App, address: &str) -> u64 { host(app, address, false) }

/// Opens a host through the ssh fixture, on UDP or (`pipe`) on ssh's channel: its route.
fn host(app: &mut App, address: &str, pipe: bool) -> u64 {
    let login = fixture(app, pipe);
    let ssh = app.root.join("ssh-fixture");
    std::fs::write(&ssh, std::fs::read_to_string(&ssh).unwrap().replace("hostname 127.0.0.1", &format!("hostname {address}"))).unwrap();
    app.call(1, commands::MuxOpen::PART, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 1, key: api::MuxKey::Backends }.encoded());
    app.result(1);
    let Envelope::Notify(n) = app.take(|e| matches!(e, Envelope::Notify(n) if matches!(Notify::read(n.part, n.notify, &n.data), Some(Notify::Mux(notify::Mux::Backends(_)))))) else { unreachable!() };
    let Some(Notify::Mux(notify::Mux::Backends(backends))) = Notify::read(n.part, n.notify, &n.data) else { unreachable!() };
    let native = backends.backends.backends.iter().find(|b| b.kind == api::MuxKind::NATIVE).unwrap().id;
    app.call(2, commands::MuxOpen::PART, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 2, key: api::MuxKey::Backend(api::MuxKeyBackend { id: native }) }.encoded());
    app.result(2);
    let Envelope::Notify(n) = app.take(|e| matches!(e, Envelope::Notify(n) if matches!(Notify::read(n.part, n.notify, &n.data), Some(Notify::Mux(notify::Mux::Tree(t))) if !t.tree.sessions.is_empty()))) else { unreachable!() };
    let Some(Notify::Mux(notify::Mux::Tree(tree))) = Notify::read(n.part, n.notify, &n.data) else { unreachable!() };
    let parent = tree.tree.sessions[0].id;
    app.call(4, commands::MuxCreate::PART, commands::MuxCreate::ID, api::MuxCreateParams { parent, command: Some(login), ..Default::default() }.encoded());
    app.result(4);
    loop {
        let event = app.take(|e| matches!(e, Envelope::Call(c) if c.part == commands::PermissionAsk::PART && c.command == commands::PermissionAsk::ID)
            || matches!(e, Envelope::Notify(n) if matches!(Notify::read(n.part, n.notify, &n.data), Some(Notify::Ssh(notify::Ssh::Opened(o))) if o.shell.is_some())));
        match event {
            Envelope::Call(call) => {
                let capabilities = [api::permission_capability_names::BACKEND_REGISTER, api::permission_capability_names::UDP, api::permission_capability_names::FILE_TEXT,
                    api::permission_capability_names::FILE_WRITE, api::permission_capability_names::AGENT_SUBMIT].map(str::to_owned).to_vec();
                let answer = Envelope::Result(api::EnvelopeResult { route: call.route, call: call.call, outcome: Outcome::Ok(api::PermissionDecision { capabilities: Some(capabilities) }.encoded()) });
                let mut bytes = Vec::new();
                messages::wire::sized(&mut bytes, |out| answer.write(out));
                app.input.as_mut().unwrap().write_all(&bytes).unwrap();
            }
            Envelope::Notify(n) => {
                let Some(Notify::Ssh(notify::Ssh::Opened(opened))) = Notify::read(n.part, n.notify, &n.data) else { unreachable!() };
                assert_eq!(opened.transport, if pipe { api::HostTransport::SSH } else { api::HostTransport::UDP }, "the host's transport");
                return opened.route;
            }
            _ => unreachable!(),
        }
    }
}

/// Runs `work` and prints, for each helper process, its CPU per wall second meanwhile, and the work's time.
fn measure(name: &str, helper: &std::path::Path, bytes: u64, work: impl FnOnce()) {
    let pids = helpers(helper);
    let before: Vec<(u64, u64, u64)> = pids.iter().map(|pid| usage(*pid)).collect();
    let start = Instant::now();
    work();
    let elapsed = start.elapsed().as_secs_f64();
    println!("ENERGY {name} seconds {elapsed:.2}");
    println!("ENERGY {name} mbytes_per_s {:.2}", bytes as f64 / elapsed / 1e6);
    for (pid, (cpu, _, interrupts)) in pids.iter().zip(before) {
        let (cpu2, _, interrupts2) = usage(*pid);
        println!("ENERGY {name} cpu_ms[{}] {:.0}", arguments(*pid), (cpu2 - cpu) as f64 / 1e6);
        println!("ENERGY {name} cpu_percent[{}] {:.1}", arguments(*pid), (cpu2 - cpu) as f64 / 1e9 / elapsed * 100.0);
        println!("ENERGY {name} interrupt_wakeups_per_s[{}] {:.0}", arguments(*pid), (interrupts2 - interrupts) as f64 / elapsed);
    }
}

/// Bytes that do not compress (the link compresses what it sends).
fn noise(len: usize, seed: u8) -> Vec<u8> {
    (0..len.div_ceil(32) as u32).flat_map(|n| messages::sha256::hash(&[&n.to_le_bytes()[..], &[seed]].concat())).take(len).collect()
}

fn variable(name: &str) -> u64 { std::env::var(name).ok().and_then(|s| s.parse().ok()).unwrap_or(0) }

/// A 20 MB file read from the host, then a 4 MB attachment stored on it. With `DISPATCH_UDP_DELAY` (ms each way) or
/// `DISPATCH_UDP_RATE` (bits a second each way) the datagrams cross a shaped path (`Shaper`), else loopback directly.
#[test]
#[ignore = "a measurement over loopback UDP (docs/benchmarks.md)"]
fn energy_udp_bulk() {
    println!();
    let helper = std::fs::canonicalize(App::helper()).unwrap();
    let (delay, rate) = (variable("DISPATCH_UDP_DELAY"), variable("DISPATCH_UDP_RATE") / 8);
    let shaped = delay > 0 || rate > 0;
    let front = std::net::UdpSocket::bind("[::1]:0").unwrap();
    let port = front.local_addr().unwrap().port();
    let mut app = App::configured(false, |_, command| { if shaped { command.env("DISPATCH_PROTOCOL_UDP_PORT", port.to_string()); } });
    let _shaper = shaped.then(|| Shaper::start(front, ([127, 0, 0, 1], port).into(), delay, rate));
    let route = udp_host(&mut app, if shaped { "::1" } else { "127.0.0.1" });
    let file = app.root.join("download.bin");
    std::fs::write(&file, noise(20_000_000, 1)).unwrap();
    // DISPATCH_UDP_PHASES=up: the upload alone.
    let down = std::env::var("DISPATCH_UDP_PHASES").map_or(true, |phases| phases.contains("down"));
    if down { measure("down", &helper, 20_000_000, || {
        let params = api::FilesReadParams { object: 50, path: file.as_os_str().as_encoded_bytes().to_vec(), offset: 0, ..Default::default() };
        call_on(&mut app, route, 100, commands::FilesRead::PART, commands::FilesRead::ID, params.encoded());
        let outcome = finished(&mut app, 100);
        let Outcome::Ok(bytes) = outcome else { panic!("files.read: {outcome:?}") };
        let read = commands::FilesRead::read_result(&bytes).unwrap();
        assert_eq!(std::fs::metadata(std::ffi::OsStr::from_bytes(&read.path)).unwrap().len(), 20_000_000);
    }); }
    let upload = noise(4_000_000, 2);
    measure("up", &helper, 4_000_000, || {
        let params = api::ChatAttachmentPutParams { name: "upload.bin".into(), bytes: upload };
        call_on(&mut app, route, 101, commands::ChatAttachmentPut::PART, commands::ChatAttachmentPut::ID, params.encoded());
        let outcome = finished(&mut app, 101);
        let Outcome::Ok(bytes) = outcome else { panic!("chat.attachment.put: {outcome:?}") };
        assert_eq!(commands::ChatAttachmentPut::read_result(&bytes).unwrap().size, 4_000_000);
    });
    app.end();
}

/// A host on ssh's channel (the paced link between two helpers) and the app's own link left idle: what each helper
/// process costs per second meanwhile (CPU, interrupt wakeups), after one exchange. `DISPATCH_ENERGY_SECONDS` long.
#[test]
#[ignore = "a measurement over the ssh fixture (docs/benchmarks.md)"]
fn energy_paced_idle() {
    println!();
    let helper = std::fs::canonicalize(App::helper()).unwrap();
    let mut app = App::new();
    let route = host(&mut app, "127.0.0.1", true);
    call_on(&mut app, route, 50, commands::SshHost::PART, commands::SshHost::ID, api::SshHostParams {}.encoded());
    assert!(matches!(finished(&mut app, 50), Outcome::Ok(_)), "ssh.host");
    // As the app, which says what it took (DispatchLink `heartbeat: true`): its link is paced from then on.
    app.heartbeat(0);
    let seconds = std::env::var("DISPATCH_ENERGY_SECONDS").ok().and_then(|s| s.parse().ok()).unwrap_or(30);
    let pids = helpers(&helper);
    let before: Vec<(u64, u64, u64)> = pids.iter().map(|pid| usage(*pid)).collect();
    let start = Instant::now();
    let mut read = 0usize;
    while start.elapsed() < Duration::from_secs(seconds) {
        if !io::wait(&[(app.output.as_raw_fd(), false)], Some(200))[0].0 { continue }
        let mut bytes = [0; 1 << 16];
        if let Ok(n) = app.output.read(&mut bytes) { read += n; }
    }
    let elapsed = start.elapsed().as_secs_f64();
    println!("ENERGY idle app_bytes_per_s {:.1}", read as f64 / elapsed);
    for (pid, (cpu, idle, interrupts)) in pids.iter().zip(before) {
        let (cpu2, idle2, interrupts2) = usage(*pid);
        println!("ENERGY idle cpu_percent[{}] {:.3}", arguments(*pid), (cpu2 - cpu) as f64 / 1e9 / elapsed * 100.0);
        println!("ENERGY idle interrupt_wakeups_per_s[{}] {:.2}", arguments(*pid), (interrupts2 - interrupts) as f64 / elapsed);
        println!("ENERGY idle idle_wakeups_per_s[{}] {:.2}", arguments(*pid), (idle2 - idle) as f64 / elapsed);
    }
    app.end();
}

/// A host on ssh's channel (the paced link between two helpers) left idle twice for `DISPATCH_IDLE_SECONDS` (360 by
/// default: longer than anything else waits; the link says nothing meanwhile), each time then used both ways: a 2 MB
/// host file read (the read that once stalled when only heartbeats went one way), a 1 MB attachment stored on the host,
/// and ssh.host. Each must finish in normal time. A measurement-length run: ignored, run by name.
#[test]
#[ignore = "waits two long idle periods (docs/benchmarks.md)"]
fn idle_host_answers_after_long_idle() {
    let idle = std::env::var("DISPATCH_IDLE_SECONDS").ok().and_then(|s| s.parse().ok()).unwrap_or(360);
    let mut app = App::new();
    // As the app: it says what it took after each read (DispatchLink `heartbeat: true`), so its link is paced.
    app.received = Some(0);
    let route = host(&mut app, "127.0.0.1", true);
    let file = app.root.join("idle.bin");
    let data = noise(2_000_000, 3);
    std::fs::write(&file, &data).unwrap();
    let mut call = 200;
    for round in 1..=2u8 {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(idle) {
            if !io::wait(&[(app.output.as_raw_fd(), false)], Some(1000))[0].0 { continue }
            let mut bytes = [0; 1 << 16];
            if let Ok(n) = app.output.read(&mut bytes) && n > 0 && let Some(received) = app.received { app.heartbeat(received + n as u64); }
        }
        let started = Instant::now();
        call += 1;
        call_on(&mut app, route, call, commands::SshHost::PART, commands::SshHost::ID, api::SshHostParams {}.encoded());
        assert!(matches!(finished(&mut app, call), Outcome::Ok(_)), "round {round}: ssh.host");
        println!("IDLE round {round}: ssh.host {:?}", started.elapsed());
        call += 1;
        let params = api::FilesReadParams { object: 60 + u32::from(round), path: file.as_os_str().as_encoded_bytes().to_vec(), offset: 0, ..Default::default() };
        call_on(&mut app, route, call, commands::FilesRead::PART, commands::FilesRead::ID, params.encoded());
        let Outcome::Ok(bytes) = finished(&mut app, call) else { panic!("round {round}: files.read failed") };
        let read = commands::FilesRead::read_result(&bytes).unwrap();
        assert_eq!(std::fs::read(std::ffi::OsStr::from_bytes(&read.path)).unwrap(), data, "round {round}: the read is exact");
        let read_took = started.elapsed();
        println!("IDLE round {round}: files.read {read_took:?}");
        call += 1;
        call_on(&mut app, route, call, commands::ChatAttachmentPut::PART, commands::ChatAttachmentPut::ID,
            api::ChatAttachmentPutParams { name: format!("upload-{round}.bin"), bytes: noise(1_000_000, round) }.encoded());
        let Outcome::Ok(bytes) = finished(&mut app, call) else { panic!("round {round}: chat.attachment.put failed") };
        assert_eq!(commands::ChatAttachmentPut::read_result(&bytes).unwrap().size, 1_000_000);
        let took = started.elapsed();
        println!("IDLE round {round} after {idle} s: read {read_took:?}, all three {took:?}");
        assert!(took < Duration::from_secs(10), "round {round}: answered in normal time after the idle period ({took:?})");
    }
    app.end();
}

/// A read with no sibling to borrow chunks from, on a UDP host route that is otherwise quiet, finishes on its own: every
/// chunk comes (or the read completes) within a bound, also when the link had been idle for seconds before it began;
/// and so does an upload the other way. Nothing else is sent meanwhile that could carry what a paced link left unsaid
/// (package D: the paced link says what it took only after news; a stall here would wait for the peer to speak).
#[test]
fn a_lone_read_and_an_upload_over_a_quiet_udp_link_finish() {
    let mut app = App::configured(false, |_, _| {});
    let route = udp_host(&mut app, "127.0.0.1");
    let bound = Duration::from_secs(30);
    let mut read = |app: &mut App, call: u64, object: u32, seed: u8| {
        let file = app.root.join(format!("lone-{object}.bin"));
        std::fs::write(&file, noise(2_000_000, seed)).unwrap();
        let start = Instant::now();
        let params = api::FilesReadParams { object, path: file.as_os_str().as_encoded_bytes().to_vec(), offset: 0, ..Default::default() };
        call_on(app, route, call, commands::FilesRead::PART, commands::FilesRead::ID, params.encoded());
        let outcome = finished(app, call);
        let Outcome::Ok(bytes) = outcome else { panic!("files.read {object}: {outcome:?}") };
        let read = commands::FilesRead::read_result(&bytes).unwrap();
        assert_eq!(std::fs::read(std::ffi::OsStr::from_bytes(&read.path)).unwrap(), noise(2_000_000, seed), "read {object} whole");
        assert!(start.elapsed() < bound, "read {object} took {:?}", start.elapsed());
    };
    read(&mut app, 100, 50, 1);
    // The link goes quiet (nothing but what it says on its own), then a read begins.
    let quiet = Instant::now();
    while quiet.elapsed() < Duration::from_secs(5) { io::wait(&[], Some(100)); }
    read(&mut app, 101, 51, 2);
    let start = Instant::now();
    let upload = noise(1_000_000, 3);
    call_on(&mut app, route, 102, commands::ChatAttachmentPut::PART, commands::ChatAttachmentPut::ID,
        api::ChatAttachmentPutParams { name: "lone.bin".into(), bytes: upload }.encoded());
    let outcome = finished(&mut app, 102);
    let Outcome::Ok(bytes) = outcome else { panic!("chat.attachment.put: {outcome:?}") };
    assert_eq!(commands::ChatAttachmentPut::read_result(&bytes).unwrap().size, 1_000_000);
    assert!(start.elapsed() < bound, "the upload took {:?}", start.elapsed());
    app.end();
}
