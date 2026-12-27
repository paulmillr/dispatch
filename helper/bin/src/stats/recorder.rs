//! `dispatch-helper stats-record`: this account's recorder of this machine's last 15 minutes (`stats.history`). A helper
//! ends with its connection, so a helper alone never has the minutes before it; this process outlives it. One runs for an
//! account on a machine since its boot (it holds a lock under `~/.dispatch/stats/`). It takes CPU, memory and disk every
//! 15 s, keeps them in memory only, and answers on a socket there. Every helper that may read stats starts it and
//! says once an hour that it is still wanted (`launch`: a second one tells the first and ends); a day after the last
//! word it ends, at once when told (`quit`: uninstall) and at its next sample when its socket is gone.
use super::{rates::Rates, source};
use crate::{tape::Tape, value};
use messages::api::{StatsHistory, StatsPoint, notify};
use std::{collections::VecDeque, fs::{self, File}, io::{self, Read, Write}, path::{Path, PathBuf}, process::{Command, Stdio},
    os::{fd::AsRawFd, unix::{fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt}, net::{UnixListener, UnixStream}}},
    sync::{Arc, Mutex, mpsc}, time::{Duration, Instant}};

/// One point a bar of the apps' charts (15 minutes in 60 bars), and one more, so the oldest bar has its own.
const EVERY: Duration = Duration::from_secs(15);
const POINTS: usize = 61;
/// How long it goes on without a helper that wants it (awake time: a laptop's sleep does not count).
const UNWANTED: Duration = Duration::from_secs(24 * 60 * 60);
/// How often a running helper says it is wanted (parts/stats.rs).
pub(crate) const RENEW: u64 = 60 * 60 * 1000;
/// The longest either end of the socket waits for the other, and the most an answer holds.
const PATIENCE: Duration = Duration::from_secs(1);
const ANSWER: u64 = 64 << 10;
/// Starts the recorder in a test's helper too (`launch`).
const ASKED: &str = "DISPATCH_STATS_RECORDER";

/// What a client says, one byte: the history, please; still wanted; end.
const HISTORY: u8 = b'h';
const WANTED: u8 = b'w';
const QUIT: u8 = b'q';

/// Where this machine's recorder is found. Named by the boot, since homes are shared between machines (NFS) and a
/// restarted one's recorder is gone.
struct Place { folder: PathBuf, name: String }

impl Place {
    fn new() -> io::Result<Self> {
        let home = crate::home_variable().filter(|home| !home.is_empty()).ok_or(io::ErrorKind::NotFound)?;
        let boot = messages::sha256::hash(source::boot()?.as_bytes());
        Ok(Self { folder: PathBuf::from(home).join(".dispatch/stats"), name: boot[..8].iter().map(|byte| format!("{byte:02x}")).collect() })
    }
    fn socket(&self) -> PathBuf { self.folder.join(format!("{}.sock", self.name)) }
    /// The folder, this account's alone. `~/.dispatch` itself is the helper's to make (`launch`): a recorder that starts
    /// late, while Dispatch is uninstalled, must not bring it back.
    fn create(&self) -> io::Result<()> {
        crate::process::contained(&self.folder)?;
        made(&self.folder)?;
        let found = fs::symlink_metadata(&self.folder)?;
        unsafe extern "C" { fn getuid() -> u32; }
        // SAFETY: a scalar call without arguments.
        if !found.is_dir() || found.uid() != unsafe { getuid() } || found.mode() & 0o077 != 0 { return Err(io::ErrorKind::PermissionDenied.into()) }
        Ok(())
    }
    /// `run` with the socket's address: its path, or on Linux one through the open folder, as a socket's path has room
    /// for about 100 bytes and a home may be deeper.
    fn at<T>(&self, run: impl FnOnce(&Path) -> io::Result<T>) -> io::Result<T> {
        if cfg!(target_os = "linux") {
            let folder = File::open(&self.folder)?;
            return run(&PathBuf::from(format!("/proc/self/fd/{}/{}.sock", folder.as_raw_fd(), self.name)));
        }
        run(&self.socket())
    }
    fn ask(&self, what: u8) -> io::Result<Vec<u8>> {
        // No socket, no recorder: said the same whatever else keeps one from being there (a path too long for one).
        fs::symlink_metadata(self.socket())?;
        let mut stream = self.at(|path| UnixStream::connect(path))?;
        stream.set_read_timeout(Some(PATIENCE))?;
        stream.set_write_timeout(Some(PATIENCE))?;
        stream.write_all(&[what])?;
        let mut answer = Vec::new();
        stream.take(ANSWER).read_to_end(&mut answer)?;
        Ok(answer)
    }
}

fn made(folder: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(folder) { Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error), _ => Ok(()) }
}

/// No recorder is there to answer.
fn absent(error: &io::Error) -> bool { matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) }

/// The recorder's 15 minutes; without a recorder nothing, and one is started for the next time.
pub(crate) fn history() -> io::Result<StatsHistory> {
    match Place::new()?.ask(HISTORY) {
        Ok(bytes) => StatsHistory::decode(&bytes).ok_or_else(|| io::ErrorKind::InvalidData.into()),
        Err(error) if absent(&error) => { launch(&Tape::default()); Ok(StatsHistory::default()) }
        Err(error) => Err(error),
    }
}

/// Ends this machine's recorder, if one runs (uninstall).
pub(crate) fn quit() -> io::Result<()> {
    match Place::new().and_then(|place| place.ask(QUIT)) { Err(error) if !absent(&error) => Err(error), _ => Ok(()) }
}

/// Starts the recorder, detached, or says to the one running that it is still wanted. Best effort: without one, history
/// is what the app saw. Never from a replay or a capture (nothing of it is on the tape), nor a helper whose home is not
/// the account's own, a test's: nobody would end it.
pub(crate) fn launch(tape: &Tape) {
    if tape.replaying() || tape.recording() || crate::drain::draining() { return }
    let asked = std::env::var_os(ASKED);
    let own = crate::process::test_root().is_none() && crate::process::home().ok().map(PathBuf::into_os_string) == crate::home_variable();
    if !own && asked.is_none() { return }
    let started = (|| {
        made(Place::new()?.folder.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        let mut command = Command::new(std::env::current_exe()?);
        // Nothing of this helper's environment stays with a process that outlives it.
        command.arg("stats-record").env_clear().current_dir("/").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        for name in ["HOME", "DISPATCH_TEST_ROOT", "TMPDIR", ASKED] { if let Some(value) = std::env::var_os(name) { command.env(name, value); } }
        let mut child = interop::sys::detached(&mut command).spawn()?;
        std::thread::Builder::new().name("stats-recorder".into()).spawn(move || child.wait().map(drop))
    })();
    if let Err(error) = started { note!("dispatch-helper: the stats recorder did not start: {error}"); }
}

/// The recorder's own process.
pub fn record() -> io::Result<()> { Recorder::run(Place::new()?, EVERY, UNWANTED) }

struct Point { at: f64, cpu: Option<f64>, memory: Option<f64>, disk: Option<f64> }

/// Reads the disk on a thread of its own: a home on a server that went away blocks the read, never CPU and memory.
struct Disk { ask: mpsc::SyncSender<()>, used: Arc<Mutex<Option<f64>>> }

impl Disk {
    fn new() -> io::Result<Self> {
        let (ask, asked) = mpsc::sync_channel(1);
        let used = Arc::new(Mutex::new(None));
        let shared = used.clone();
        std::thread::Builder::new().name("stats-disk".into()).spawn(move || for () in asked {
            let read = one("stats.disks", 2, &mut Rates::default()).ok();
            *shared.lock().unwrap_or_else(|e| e.into_inner()) = read.and_then(|read| match read {
                notify::Stats::Disk(disk) => percent(disk.total.checked_sub(disk.available)?, disk.total),
                _ => None,
            });
        })?;
        Ok(Self { ask, used })
    }
    /// What the last read found, once; and the next read begun.
    fn next(&self) -> Option<f64> {
        let used = self.used.lock().unwrap_or_else(|e| e.into_inner()).take();
        let _ = self.ask.try_send(());
        used
    }
}

fn percent(used: u64, total: u64) -> Option<f64> { (total > 0).then(|| (used as f64 / total as f64 * 100.0).clamp(0.0, 100.0)) }

/// One read, as the stats workers make it (stats/mod.rs `worker`).
fn one(operation: &str, slot: usize, rates: &mut Rates) -> io::Result<notify::Stats> {
    let bytes = source::read(operation, false)?;
    rates.read(slot, false, &value::read(&bytes)?)?.pop().ok_or_else(|| io::ErrorKind::InvalidData.into())
}

struct Recorder { rates: Rates, disk: Disk, points: VecDeque<Point> }

impl Recorder {
    /// Records until it is told to end, nobody wanted it for `unwanted`, or its socket is gone.
    fn run(place: Place, every: Duration, unwanted: Duration) -> io::Result<()> {
        place.create()?;
        let lock = File::options().read(true).write(true).create(true).truncate(false).mode(0o600).open(place.folder.join(format!("{}.lock", place.name)))?;
        // One runs already: it hears that it is wanted.
        if lock.try_lock().is_err() { let _ = place.ask(WANTED); return Ok(()) }
        place.sweep();
        match fs::remove_file(place.socket()) { Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error), _ => {} }
        let listener = place.at(|path| UnixListener::bind(path))?;
        fs::set_permissions(place.socket(), fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let inode = fs::symlink_metadata(place.socket())?.ino();
        let mine = || fs::symlink_metadata(place.socket()).is_ok_and(|found| found.ino() == inode);
        let mut recorder = Recorder { rates: Rates::default(), disk: Disk::new()?, points: VecDeque::new() };
        // CPU is what happened between two reads: the first point comes a second after this one.
        let _ = one("stats.host", 0, &mut recorder.rates);
        recorder.disk.next();
        let (mut next, mut wanted) = (Instant::now() + every.min(Duration::from_secs(1)), Instant::now());
        loop {
            let wait = next.saturating_duration_since(Instant::now()).as_millis() as u64 + 1;
            crate::io::wait(&[(listener.as_raw_fd(), false)], Some(wait));
            while let Ok((stream, _)) = listener.accept() {
                match recorder.answer(stream) {
                    Some(QUIT) => { let _ = fs::remove_file(place.socket()); return Ok(()) }
                    Some(_) => wanted = Instant::now(),
                    None => {}
                }
            }
            let now = Instant::now();
            if now < next { continue }
            if !mine() { return Ok(()) }
            if now.duration_since(wanted) >= unwanted { let _ = fs::remove_file(place.socket()); return Ok(()) }
            recorder.sample()?;
            // On its own beat, so each bar of a chart gets one point; late by more than a beat, it starts a new one.
            next += every;
            if next <= now { next = now + every; }
        }
    }

    fn sample(&mut self) -> io::Result<()> {
        let (mut cpu, mut memory) = (None, None);
        match one("stats.host", 0, &mut self.rates) {
            Ok(notify::Stats::Sample(sample)) => {
                cpu = sample.cpu.map(|cpu| cpu.clamp(0.0, 100.0));
                memory = sample.memory.and_then(|memory| percent(memory.used, memory.total));
            }
            _ => self.rates.failed(0, false),
        }
        self.points.push_back(Point { at: source::elapsed()?, cpu, memory, disk: self.disk.next() });
        if self.points.len() > POINTS { self.points.pop_front(); }
        Ok(())
    }

    /// Answers one client and says what it wanted; None: it said nothing in time.
    fn answer(&self, mut stream: UnixStream) -> Option<u8> {
        stream.set_nonblocking(false).ok()?;
        stream.set_read_timeout(Some(PATIENCE)).ok()?;
        stream.set_write_timeout(Some(PATIENCE)).ok()?;
        let mut what = [0];
        stream.read_exact(&mut what).ok()?;
        if what[0] == HISTORY { let _ = stream.write_all(&self.history().ok()?.encoded()); }
        Some(what[0])
    }

    /// The points of the last 15 minutes: one from before a sleep may be older.
    fn history(&self) -> io::Result<StatsHistory> {
        let now = source::elapsed()?;
        let window = (EVERY * POINTS as u32).as_millis() as f64;
        Ok(StatsHistory { points: self.points.iter().filter_map(|point| {
            let age = ((now - point.at) * 1000.0).max(0.0);
            (age <= window).then(|| StatsPoint { age: age as u32, cpu: point.cpu, memory: point.memory, disk: point.disk })
        }).collect() })
    }
}

impl Place {
    /// Removes what recorders of earlier boots left, a day old and held by none (another machine's may live here).
    fn sweep(&self) {
        for entry in fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            let path = entry.path();
            let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()).filter(|stem| *stem != self.name) else { continue };
            let old = entry.metadata().and_then(|found| found.modified()).ok().and_then(|at| at.elapsed().ok()).is_some_and(|age| age > UNWANTED);
            let free = File::open(self.folder.join(format!("{stem}.lock"))).map_or(true, |lock| lock.try_lock().is_ok());
            if old && free { let _ = fs::remove_file(path); }
        }
    }
}

#[cfg(test)]
#[path = "recorder.test.rs"]
mod tests;
