//! Live, on this machine's loopback: every pair of client and server, stock (`mosh-client`, `mosh-server`) and this
//! crate's (`ssp` in either role), runs the same program, and each client's terminal must show the same screen.
//! Needs stock mosh and `script` (for the client's pty: util-linux's, or the BSD one on a Mac); a test without what it
//! needs says so on standard error (`NAME: skipped, needs PROGRAM`, shown whatever the harness captures) and passes.

use dispatch_protocol_interop::screen::{Grid, grid};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use term::{Config, Term};

/// A program whose screen depends only on what is typed: it clears the screen (a stock server's starts with a blank row
/// before the program's output), prints a banner with color and wide characters, then answers each line read (the
/// terminal echoes it).
const PROGRAM: &str = r#"printf '\033[H\033[2J\033[1;31mready\033[0m \344\270\255\346\226\207\n'; while read l; do printf 'got: %s\n' "$l"; done"#;
const SIZE: (u16, u16) = (80, 24);
/// mosh-client's warning when the end of the session was not acknowledged (its first line).
const UNCLEAN: &str = "mosh did not shut down cleanly";
/// Longest wait for a screen, a start or an exit.
const PATIENCE: Duration = Duration::from_secs(15);

/// `program` as found on this run's PATH (its own path when it names one).
fn found(program: &str) -> Option<std::path::PathBuf> {
    if program.contains('/') { return Some(program.into()) }
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).map(|dir| dir.join(program))
        .find(|path| std::fs::metadata(path).is_ok_and(|m| m.is_file() && std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 != 0))
}

fn installed(program: &str) -> bool { found(program).is_some() }

/// What the tests run as `program`: its full path, since each runs with a PATH of only /usr/bin:/bin (stock mosh lives
/// elsewhere: a Mac's Homebrew).
fn resolved(program: &str) -> String {
    found(program).map_or_else(|| program.to_owned(), |path| path.to_string_lossy().into_owned())
}

/// Whether a program the current test needs is not on this run's PATH; if so it says, on standard error as itself (the
/// harness captures only the print macros), that it was skipped and why.
fn missing(programs: &[&str]) -> bool {
    let absent: Vec<_> = programs.iter().copied().filter(|program| !installed(program)).collect();
    if absent.is_empty() { return false }
    let name = std::thread::current().name().unwrap_or("a test").to_owned();
    let _ = writeln!(std::io::stderr(), "{name}: skipped, needs {} (not on PATH)", absent.join(", "));
    true
}

/// One probe's private working directory and environment; never set variables on the test process.
struct Lab(std::path::PathBuf);
impl Lab {
    fn new() -> Self {
        use std::{os::unix::fs::DirBuilderExt, sync::atomic::{AtomicU64, Ordering::Relaxed}};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let root = std::env::temp_dir().join(format!("dispatch-interop-{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed)));
            match std::fs::DirBuilder::new().mode(0o700).create(&root) {
                Ok(()) => return Self(root),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("{}: {error}", root.display()),
            }
        }
    }
    fn configure(&self, command: &mut Command) {
        command.current_dir(&self.0).env("HOME", &self.0).env("TMPDIR", &self.0);
    }
}
impl Drop for Lab {
    fn drop(&mut self) { std::fs::remove_dir_all(&self.0).unwrap(); }
}

/// The two independent probes keep their own subcase order, with results returned in stock/fork order.
fn independent<T: Send>(programs: [&'static str; 2], run: impl Fn(&'static str, &Lab) -> T + Sync) -> [T; 2] {
    std::thread::scope(|scope| {
        let run = &run;
        programs.map(|program| scope.spawn(move || run(program, &Lab::new()))).map(|child| child.join().unwrap())
    })
}

/// Runs `server` (`new -i 127.0.0.1 -p 0 -- sh -c PROGRAM`) with `env` on top of a small environment: the connect
/// line's port and key, and the detached server's pid (from its "detached, pid = N" line) to end it whatever happens.
fn start(server: &str, program: &str, env: &[(&str, &str)]) -> (u16, ssp::mosh::Key, Option<u32>) {
    start_in(server, program, env, None)
}

fn start_in(server: &str, program: &str, env: &[(&str, &str)], lab: Option<&Lab>) -> (u16, ssp::mosh::Key, Option<u32>) {
    let mut command = Command::new(resolved(server));
    command.args(["new", "-i", "127.0.0.1", "-p", "0", "--", "sh", "-c", program])
        .env_clear().env("LANG", "C.UTF-8").env("PATH", "/usr/bin:/bin").env("MOSH_SERVER_NETWORK_TMOUT", "15").envs(env.iter().copied())
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(lab) = lab { lab.configure(&mut command); }
    let mut child = command.spawn().unwrap();
    let connect = BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok)
        .find_map(|l| ssp::mosh::Connect::parse(l.trim())).expect("no connect line").expect("a well-formed connect line");
    let mut errors = String::new();
    child.stderr.take().unwrap().read_to_string(&mut errors).unwrap();
    child.wait().unwrap();
    let pid = errors.split("pid = ").nth(1).and_then(|p| p.split(']').next()?.trim().parse().ok());
    (connect.port, connect.key, pid)
}

/// Sends signal `name` (as kill(1) spells it) to `pid`.
fn signal(name: &str, pid: u32) {
    let _ = Command::new("kill").args([format!("-{name}"), pid.to_string()]).stderr(Stdio::null()).status();
}

/// Whether process `pid` is gone (or a zombie) within `limit`.
fn gone(pid: u32, limit: Duration) -> bool {
    let start = Instant::now();
    let alive = || if cfg!(target_os = "linux") {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| s.rsplit_once(") ").is_some_and(|(_, rest)| !rest.starts_with('Z')))
    } else {
        Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().is_ok_and(|o| o.stdout.trim_ascii().first().is_some_and(|s| *s != b'Z'))
    };
    while alive() {
        if start.elapsed() > limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

/// A client on its own pty (`script`), its terminal's output parsed as a terminal of `SIZE` would show it. The
/// terminal has two lines of earlier output, as a terminal pane does: its cursor is not at home when the client starts
/// (and entering the alternate screen keeps it where it is).
struct Shown {
    child: Child,
    output: Arc<Mutex<Vec<u8>>>,
}

impl Shown {
    fn new(client: &str, port: u16, key: &str) -> Shown {
        Self::new_in(client, port, key, None)
    }

    fn new_in(client: &str, port: u16, key: &str, lab: Option<&Lab>) -> Shown {
        let line = format!("stty cols {} rows {}; printf 'earlier\\noutput\\n'; exec {} 127.0.0.1 {port}", SIZE.0, SIZE.1, resolved(client));
        let mut command = Command::new("script");
        // util-linux's: `-c` a command line; the BSD one (a Mac's): the command after the file.
        if cfg!(target_os = "linux") { command.args(["-q", "-e", "-c", &line, "/dev/null"]); } else { command.args(["-q", "-e", "/dev/null", "sh", "-c", &line]); }
        command
            .env_clear().env("MOSH_KEY", key).env("LANG", "C.UTF-8").env("TERM", "xterm-256color").env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        if let Some(lab) = lab { lab.configure(&mut command); }
        let mut child = command.spawn().unwrap();
        let output = Arc::new(Mutex::new(Vec::new()));
        let (mut from, to) = (child.stdout.take().unwrap(), output.clone());
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = from.read(&mut buf) {
                to.lock().unwrap().extend(&buf[..n]);
            }
        });
        Shown { child, output }
    }

    fn grid(&self) -> Grid {
        let mut term = Term::new(Config { cols: SIZE.0, rows: SIZE.1, scrollback: 0, ..Config::default() });
        term.feed(&self.output.lock().unwrap());
        grid(&term.snapshot())
    }

    fn text(&self) -> String {
        self.grid().rows.iter().map(|r| r.iter().map(|c| c.0.as_str()).collect::<String>().trim_end().to_string() + "\n").collect()
    }

    /// Whether the screen shows `wanted` within `limit`.
    fn shows(&self, wanted: &str, limit: Duration) -> bool {
        let start = Instant::now();
        while !self.text().contains(wanted) {
            if start.elapsed() > limit {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    /// The screen once it shows `wanted`.
    fn wait(&self, wanted: &str) -> Grid {
        assert!(self.shows(wanted, PATIENCE), "{wanted:?} never showed; screen:\n{}", self.text());
        self.grid()
    }

    /// The client's pid (`script`'s child).
    fn pid(&self) -> u32 {
        let id = self.child.id();
        if cfg!(target_os = "linux") {
            return std::fs::read_to_string(format!("/proc/{id}/task/{id}/children")).unwrap().split_whitespace().next().unwrap().parse().unwrap()
        }
        let table = Command::new("ps").args(["-A", "-o", "pid=,ppid="]).output().unwrap().stdout;
        String::from_utf8_lossy(&table).lines().find_map(|line| {
            let mut words = line.split_whitespace();
            let (pid, parent) = (words.next()?.parse().ok()?, words.next()?.parse::<u32>().ok()?);
            (parent == id).then_some(pid)
        }).expect("script's child")
    }

    /// The client's terminal got `text` (as one piece: a message, not a screen).
    fn printed(&self, text: &str) -> bool {
        String::from_utf8_lossy(&self.output.lock().unwrap()).contains(text)
    }

    fn typed(&mut self, keys: &[u8]) {
        self.child.stdin.as_mut().unwrap().write_all(keys).unwrap();
        self.child.stdin.as_mut().unwrap().flush().unwrap();
    }

    /// The client's exit status once it ended (None: it did not within `limit`; it is killed then).
    fn ended(&mut self, limit: Duration) -> Option<i32> {
        let start = Instant::now();
        while start.elapsed() < limit {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.code();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        None
    }
}

/// The screen the program draws when `hello` is typed, as a terminal shows it.
fn expected() -> Grid {
    let mut term = Term::new(Config { cols: SIZE.0, rows: SIZE.1, scrollback: 0, ..Config::default() });
    term.feed("\x1b[H\x1b[2J\x1b[1;31mready\x1b[0m 中文\r\nhello\r\ngot: hello\r\n".as_bytes());
    grid(&term.snapshot())
}

#[test]
fn every_client_and_server_pair_shows_the_same_screen() {
    if missing(&["mosh-client", "mosh-server", "script"]) { return }
    let ours = |name: &str| if name.starts_with("ssp") { env!("CARGO_BIN_EXE_ssp") } else { name }.to_string();
    let (mut found, mut wanted) = (Vec::new(), Vec::new());
    for server in ["mosh-server", "ssp-server"] {
        for client in ["mosh-client", "ssp-client"] {
            let (port, key, pid) = start(&ours(server), PROGRAM, &[]);
            let mut shown = Shown::new(&ours(client), port, &key.to_string());
            shown.wait("ready");
            shown.typed(b"hello\r");
            let screen = shown.wait("got: hello");
            // Ctrl-D: the program reads end of input and exits, then the session ends and so does the client.
            shown.typed(b"\x04");
            let status = shown.ended(PATIENCE);
            if let Some(pid) = pid {
                signal("TERM", pid);
            }
            found.push((client, server, screen.lines(), status));
            wanted.push((client, server, expected().lines(), Some(0)));
        }
    }
    assert_eq!(found, wanted);
}

#[test]
fn the_client_counts_colors_as_mosh_client_does() {
    if missing(&["mosh-client"]) { return }
    // `-c`, which the mosh wrapper asks first: terminfo's colors (16 and 32-bit entries, none, unknown terminal).
    let count = |client: &str, term: &str| {
        let out = Command::new(resolved(client)).arg("-c").env_clear().env("TERM", term).output().unwrap();
        (String::from_utf8_lossy(&out.stdout).trim().to_string(), out.status.success())
    };
    let terms = ["xterm-256color", "xterm", "tmux-256color", "dumb", "xterm-direct", "no-such-terminal"];
    let stock: Vec<_> = terms.iter().map(|t| count("mosh-client", t)).collect();
    let ours: Vec<_> = terms.iter().map(|t| count(env!("CARGO_BIN_EXE_ssp"), t)).collect();
    assert_eq!(ours, stock);
}

/// Runs `server` with `program` (sh -c) and a stock client; its screen once it shows `marker`.
fn shown_by(server: &str, program: &str, marker: &str) -> Grid {
    let (port, key, _) = start(server, program, &[]);
    let mut shown = Shown::new("mosh-client", port, &key.to_string());
    let screen = shown.wait(marker);
    shown.typed(b"\x04");
    shown.ended(PATIENCE);
    screen
}

#[test]
fn a_stock_client_shows_what_our_server_draws() {
    if missing(&["mosh-client", "script"]) { return }
    // Where terminals' rules differ: a wide character meeting the last column, a backspace while a wrap is pending,
    // grapheme clusters (neither our server nor a stock client joins them); each then a marker line.
    let wide = "\u{4e2d}";
    let cases = [format!("{}{wide}", "a".repeat(79)), format!("{}{wide}", "b".repeat(78)), format!("{}\x08Y", "c".repeat(80)),
                 "\u{1f469}\u{200d}\u{1f4bb} \u{1f1fa}\u{1f1f8} \u{2764}\u{fe0f} \u{263a}\u{fe0e} \u{1f44d}\u{1f3fd} e\u{301}".into()];
    let (mut found, mut wanted) = (Vec::new(), Vec::new());
    for case in cases.iter().map(|c| format!("{c}\nmarker\n")).chain([cases.join("\n") + "\nmarker\n"]) {
        let octal: String = case.bytes().map(|b| format!("\\{b:03o}")).collect();
        let screen = shown_by(env!("CARGO_BIN_EXE_ssp"), &format!("printf '{octal}'; read l"), "marker");
        // Our server's screen (its first line feed, then the program's output through the pty: LF to CR LF) as a stock
        // client can show it.
        let mut server = dispatch_protocol_interop::screen::Screen::server(SIZE.0, SIZE.1);
        server.term_mut().feed(format!("\r\n{}", case.replace('\n', "\r\n")).as_bytes());
        let intended = grid(&term::degrade(server.snapshot(), &term::Target::MOSH, &term::Colors::default().palette));
        found.push((case.clone(), screen.lines()));
        wanted.push((case, intended.lines()));
    }
    assert_eq!(found, wanted);
}

#[test]
fn a_stock_client_ends_with_the_same_row_from_either_server() {
    if missing(&["mosh-client", "mosh-server", "script"]) { return }
    // A flag (a regional indicator pair: a cell each on a stock server), then its first two cells written over. Our
    // server once sent clusters cut down to their first code point (a lone regional indicator, which a stock client
    // places otherwise), so the overwrite landed on other cells (fixtures/cases/E1.json, E2.json).
    let program = r#"printf '\033[H\033[2J\360\237\207\272\360\237\207\270 xyz\n'; sleep 1; printf '\033[1;1Hab\033[3;1Hmarker'; read l"#;
    assert_eq!(shown_by(env!("CARGO_BIN_EXE_ssp"), program, "marker").lines(), shown_by("mosh-server", program, "marker").lines());
}

/// Our client in this process (ssp's Client, a stock client's rules for host bytes) on a stock mosh-server running
/// `program` at `size`: once its screen shows `marker` it takes the size `then` (when given); its screen once nothing
/// changed for a while.
fn ours_of_stock(program: &str, size: (u16, u16), marker: &str, then: Option<(u16, u16)>) -> Grid {
    use dispatch_protocol_interop::screen::Screen;
    let (port, key, pid) = start("mosh-server", program, &[]);
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.connect(("127.0.0.1", port)).unwrap();
    let start = Instant::now();
    let now = || start.elapsed().as_millis() as u64;
    let mut client = ssp::mosh::Client::new(&key, Screen::client(size.0, size.1), size, 0, 3).unwrap();
    // Datagrams both ways until `done` holds and the screen stayed the same for a while (or the patience ran out).
    let exchange = |client: &mut ssp::mosh::Client<Screen>, done: &dyn Fn(&Grid) -> bool| {
        let (mut changed, mut buf) = (Instant::now(), [0u8; 4096]);
        while start.elapsed() < PATIENCE * 2 && !(done(&client.screen().grid()) && changed.elapsed() > Duration::from_millis(500)) {
            let mut out = Vec::new();
            client.send(now(), &mut out).unwrap();
            out.iter().for_each(|d| drop(socket.send(d)));
            let wait = client.deadline(now()).map_or(20, |d| d.saturating_sub(now())).clamp(1, 20);
            socket.set_read_timeout(Some(Duration::from_millis(wait))).unwrap();
            if let Ok(n) = socket.recv(&mut buf) {
                if client.receive(now(), false, &buf[..n]).unwrap_or(false) {
                    changed = Instant::now();
                }
            }
        }
    };
    let text = |grid: &Grid| grid.lines().join("\n");
    exchange(&mut client, &|grid| text(grid).contains(marker));
    if let Some((cols, rows)) = then {
        client.resize(now(), cols, rows);
        exchange(&mut client, &|grid| grid.rows.len() == usize::from(rows) && grid.rows[0].len() == usize::from(cols));
    }
    if let Some(pid) = pid {
        signal("TERM", pid);
    }
    client.screen().grid()
}

#[test]
fn our_client_of_a_stock_server_holds_its_screen_through_the_frame_generators_traps() {
    if missing(&["mosh-server"]) { return }
    // helper/protocol/ssp/spec.md 8.6, trap 1: the bottom row filled, the program's cursor left in its last column (20); the
    // server's frame writes the row and backs up with one BS counted from one column past the edge.
    let filled = ours_of_stock(r#"sleep 1; printf '\033[5;1H01234567890123456789'; read l"#, (20, 5), "0123456789", None);
    // Trap 4: a wide character in columns 19 and 20, then 19 columns: the server's model keeps it in the new last
    // column, half shown, and its full redraw prints it there, then CR LF.
    let narrowed = ours_of_stock(r#"sleep 1; printf '\033[2;1Hxxxxxxxxxxxxxxxxxx\344\270\255\033[4;1Hnext\033[5;1H'; read l"#, (20, 5), "next", Some((19, 5)));
    assert_eq!([filled.lines(), narrowed.lines()], [
        vec!["4: 01234567890123456789".to_string(), "cursor (19, 4)".into()],
        vec!["1: xxxxxxxxxxxxxxxxxx\u{4e2d}".to_string(), "3: next".into(), "cursor (0, 4)".into()],
    ]);
}

/// How a server ends (helper/protocol/ssp/spec.md 11, 2.3, 6.11), with a stock client: our server as the stock one. Per case
/// the client's exit status and warning and whether the server is gone; the client must still work after a SIGUSR1
/// that MOSH_SERVER_SIGNAL_TMOUT holds back.
#[test]
fn a_server_ends_as_the_stock_one_does() {
    if missing(&["mosh-client", "mosh-server", "script"]) { return }
    let cases: [(&str, &[(&str, &str)]); 6] = [("TERM before any client", &[]), ("TERM", &[]), ("INT", &[]), ("USR1", &[]),
        ("USR1 within MOSH_SERVER_SIGNAL_TMOUT", &[("MOSH_SERVER_SIGNAL_TMOUT", "60")]),
        ("MOSH_SERVER_NETWORK_TMOUT, client stopped", &[("MOSH_SERVER_NETWORK_TMOUT", "1")])];
    let probes = independent(["mosh-server", env!("CARGO_BIN_EXE_ssp")], |server, lab| {
        let (mut found, mut wanted) = (Vec::new(), Vec::new());
        for (case, env) in cases {
            let (port, key, pid) = start_in(server, PROGRAM, env, Some(lab));
            let pid = pid.unwrap();
            if case.ends_with("before any client") {
                signal("TERM", pid);
                found.push((case, None, false, true, gone(pid, PATIENCE)));
                wanted.push((case, None, false, true, true));
                continue;
            }
            let mut shown = Shown::new_in("mosh-client", port, &key.to_string(), Some(lab));
            shown.wait("ready");
            let works = match case {
                "USR1 within MOSH_SERVER_SIGNAL_TMOUT" => {
                    signal("USR1", pid);
                    shown.typed(b"hello\r");
                    let works = shown.shows("got: hello", PATIENCE);
                    shown.typed(b"\x04");
                    works
                }
                "MOSH_SERVER_NETWORK_TMOUT, client stopped" => {
                    // No client state for 1 s: the server stops and ends at its next wake-up, before the stopped client
                    // can answer; the client, woken, waits for a server that is gone.
                    signal("STOP", shown.pid());
                    let stopped = gone(pid, PATIENCE);
                    signal("CONT", shown.pid());
                    stopped
                }
                name => (signal(name, pid), true).1,
            };
            let status = shown.ended(if case.contains("NETWORK") { Duration::from_secs(2) } else { PATIENCE });
            found.push((case, status, shown.printed(UNCLEAN), works, gone(pid, PATIENCE)));
            wanted.push((case, (!case.contains("NETWORK")).then_some(0), false, true, true));
            signal("KILL", pid);
        }
        (found, wanted)
    });
    let (found, mut wanted): (Vec<_>, Vec<_>) = probes.into_iter().unzip();
    // On a Mac (BSD script around the client) both clients end once continued, where Linux's wait: there ours must end
    // as stock's does.
    if !cfg!(target_os = "linux") {
        let stock: Option<i32> = found[0].iter().find(|row| row.0.contains("NETWORK")).and_then(|row| row.1);
        for row in wanted.iter_mut().flatten().filter(|row| row.0.contains("NETWORK")) { row.1 = stock; }
    }
    assert_eq!(found.concat(), wanted.concat());
}

/// How a client ends (spec 6.13, 10.1, 10.3), on a stock server: ours as mosh-client. A stop request runs the
/// shutdown exchange (clean exit, the server gone); quitting while the server is frozen gives up with mosh-client's
/// warning and status 1; a server silent after contact brings the last-contact bar, never an end; every end prints
/// `[mosh is exiting.]`.
#[test]
fn a_client_ends_as_the_stock_one_does() {
    if missing(&["mosh-client", "mosh-server", "script"]) { return }
    let probes = independent(["mosh-client", env!("CARGO_BIN_EXE_ssp")], |client, lab| {
        let (mut found, mut wanted) = (Vec::new(), Vec::new());
        for case in ["TERM", "INT", "HUP", "PIPE", "quit, server stopped", "quit after the server fell silent"] {
            let (port, key, pid) = start_in("mosh-server", PROGRAM, &[], Some(lab));
            let pid = pid.unwrap();
            let mut shown = Shown::new_in(client, port, &key.to_string(), Some(lab));
            shown.wait("ready");
            let mut noticed = true;
            match case {
                "quit, server stopped" => {
                    signal("STOP", pid);
                    shown.typed(b"\x1e.");
                }
                "quit after the server fell silent" => {
                    signal("STOP", pid);
                    noticed = shown.shows("mosh: Last contact", PATIENCE);
                    signal("CONT", pid);
                    shown.typed(b"\x1e.");
                }
                name => signal(name, shown.pid()),
            }
            let status = shown.ended(PATIENCE);
            found.push((client, case, status, shown.printed(UNCLEAN), shown.printed("[mosh is exiting.]"), noticed, gone(pid, Duration::from_secs(2))));
            let clean = case != "quit, server stopped";
            wanted.push((client, case, Some(if clean { 0 } else { 1 }), !clean, true, true, clean));
            signal("KILL", pid);
        }
        (found, wanted)
    });
    let (found, wanted): (Vec<_>, Vec<_>) = probes.into_iter().unzip();
    assert_eq!(found.concat(), wanted.concat());
}

/// A client that never hears its server (spec 10.1, 6.13): the "nothing received" bar, after 15 s the time-out bar
/// and the shutdown exchange, then mosh-client's connection failure message and status 1. Ours as mosh-client, both
/// at once.
#[test]
fn a_client_gives_up_on_a_silent_port_as_the_stock_one_does() {
    if missing(&["mosh-client", "script"]) { return }
    let [stock, fork] = std::array::from_fn(|_| std::net::UdpSocket::bind("127.0.0.1:0").unwrap());
    let found = independent(["mosh-client", env!("CARGO_BIN_EXE_ssp")], |client, lab| {
        let sink = if client == "mosh-client" { &stock } else { &fork };
        let port = sink.local_addr().unwrap().port();
        let mut shown = Shown::new_in(client, port, "AAAAAAAAAAAAAAAAAAAAAA", Some(lab));
        let waiting = shown.shows(&format!("mosh: Nothing received from server on UDP port {port}."), PATIENCE);
        let gave_up = shown.shows("mosh: Timed out waiting for server...", PATIENCE * 2);
        let status = shown.ended(PATIENCE);
        let failed = shown.printed(&format!("mosh did not make a successful connection to 127.0.0.1:{port}."));
        (client, waiting, gave_up, status, failed, shown.printed("[mosh is exiting.]"), shown.printed(UNCLEAN))
    });
    let wanted = found.map(|f| (f.0, true, true, Some(1), true, true, false));
    assert_eq!(found, wanted);
}

/// Without a terminal (its own window size unreadable, a fatal error: spec 6.13) a client ends at once, status 1.
#[test]
fn a_client_without_a_terminal_ends_at_once_as_the_stock_one_does() {
    if missing(&["mosh-client"]) { return }
    let run = |client: &str| {
        let begun = Instant::now();
        let status = Command::new(resolved(client)).args(["127.0.0.1", "9"]).env_clear().env("MOSH_KEY", "AAAAAAAAAAAAAAAAAAAAAA").env("TERM", "xterm")
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap();
        (status.code(), begun.elapsed() < Duration::from_secs(2))
    };
    assert_eq!(run(env!("CARGO_BIN_EXE_ssp")), run("mosh-client"));
}

/// The pty alone tells a server that its program's side ended (spec 6.13): a background job in the program's own
/// process group dies of the hangup when the program exits, so the session ends at once; one in its own session, or
/// ignoring the hangup, keeps the pty and the session open until it exits. The program exits only once the job reports
/// from its new session (through a pipe), else the hangup could reach the job before it left. Our server as the stock
/// one, with a stock client: its status and whether it ended only with the background job.
#[test]
fn a_server_ends_with_its_pty_as_the_stock_one_does() {
    if missing(&["mosh-client", "mosh-server", "script", "setsid"]) { return }
    let cases = [
        ("in the program's group", "sleep 5 & echo started"),
        ("in its own session", "setsid -f sh -c 'exec >&2; echo left >&3; exec 3>&- sleep 5' 3>&1 | read l; echo started"),
        ("ignoring the hangup", "trap '' HUP; sleep 5 & echo started"),
    ];
    let probes = independent(["mosh-server", env!("CARGO_BIN_EXE_ssp")], |server, lab| {
        let (mut found, mut wanted) = (Vec::new(), Vec::new());
        for (case, program) in cases {
            let (port, key, pid) = start_in(server, program, &[], Some(lab));
            let begun = Instant::now();
            let status = Shown::new_in("mosh-client", port, &key.to_string(), Some(lab)).ended(PATIENCE);
            found.push((server, case, status, begun.elapsed() >= Duration::from_secs(4)));
            wanted.push((server, case, Some(0), !case.contains("group")));
            signal("KILL", pid.unwrap());
        }
        (found, wanted)
    });
    let (found, wanted): (Vec<_>, Vec<_>) = probes.into_iter().unzip();
    assert_eq!(found.concat(), wanted.concat());
}

/// A server holds its program until the first client state (spec 2.7): a program that prints when it started, a
/// client coming 1.5 s after the server; the program must not have started before the client. Ours as stock.
#[test]
fn a_server_holds_its_program_until_the_client_comes_as_the_stock_one_does() {
    if missing(&["mosh-client", "mosh-server", "script"]) { return }
    let clock = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
    let held = independent(["mosh-server", env!("CARGO_BIN_EXE_ssp")], |server, lab| {
        // Milliseconds: GNU date's %N; BSD date (a Mac's) has none.
        let now = if cfg!(target_os = "linux") { "date +%s%3N" } else { "/usr/bin/perl -MTime::HiRes=time -e 'printf q(%d), time*1000'" };
        let (port, key, _) = start_in(server, &format!("echo \"started $({now}) .\"; read l"), &[], Some(lab));
        std::thread::sleep(Duration::from_millis(1500));
        let came = clock();
        let mut shown = Shown::new_in("mosh-client", port, &key.to_string(), Some(lab));
        let text = shown.wait(" .").lines().join("\n");
        let started: u128 = text.split("started ").nth(1).and_then(|t| t.split(' ').next()?.parse().ok()).unwrap();
        shown.typed(b"\x04");
        (started >= came, shown.ended(PATIENCE))
    });
    assert_eq!(held, [(true, Some(0)); 2]);
}
