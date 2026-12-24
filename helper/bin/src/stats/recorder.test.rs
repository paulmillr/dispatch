use super::*;

struct Scratch(PathBuf);
impl Scratch {
    fn new(name: &str) -> (Self, Place) {
        let root = std::env::temp_dir().join(format!("dispatch-recorder-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join(".dispatch")).unwrap();
        let place = Place { folder: root.join(".dispatch/stats"), name: "boot".into() };
        (Self(root), place)
    }
    fn place(&self) -> Place { Place { folder: self.0.join(".dispatch/stats"), name: "boot".into() } }
}
impl Drop for Scratch { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }

const TICK: Duration = Duration::from_millis(40);
const LONG: Duration = Duration::from_secs(3600);

fn eventually<T>(mut found: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = found() { return value }
        assert!(start.elapsed() < Duration::from_secs(20), "it did not happen");
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn read(place: &Place) -> Option<Vec<StatsPoint>> { place.ask(HISTORY).ok().map(|bytes| StatsHistory::decode(&bytes).unwrap().points) }

/// One recorder for an account: it samples on its own, keeps no more than its 15 minutes, answers oldest first, writes
/// nothing but its lock, and ends when told; a second one only tells it that it is wanted.
#[test]
fn one_recorder_keeps_the_newest_points_until_it_is_told_to_end() {
    let (scratch, place) = Scratch::new("one");
    let first = std::thread::spawn(move || Recorder::run(place, TICK, LONG));
    let place = scratch.place();
    let points = eventually(|| read(&place).filter(|points| points.len() == POINTS));
    assert!(points.is_sorted_by(|a, b| a.age > b.age), "oldest first: {points:?}");
    assert!(points.iter().all(|point| [point.cpu, point.memory, point.disk].into_iter().flatten().all(|n| (0.0..=100.0).contains(&n))));
    assert!(points.iter().any(|point| point.cpu.is_some()) && points.iter().all(|point| point.memory.is_some_and(|memory| memory > 0.0)));
    assert!(points.iter().any(|point| point.disk.is_some_and(|disk| disk > 0.0)), "the disk is read beside them");
    std::thread::sleep(TICK * 3);
    assert_eq!(read(&place).unwrap().len(), POINTS, "the oldest go");

    Recorder::run(scratch.place(), TICK, LONG).unwrap();
    assert!(!first.is_finished(), "the second one ends, the first goes on");
    let names = || { let mut names: Vec<_> = fs::read_dir(&place.folder).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect(); names.sort(); names };
    assert_eq!(names(), ["boot.lock", "boot.sock"]);
    assert_eq!(fs::metadata(place.folder.join("boot.lock")).unwrap().len(), 0);
    assert_eq!([place.folder.clone(), place.socket()].map(|path| fs::metadata(path).unwrap().mode() & 0o777), [0o700, 0o600]);

    place.ask(QUIT).unwrap();
    first.join().unwrap().unwrap();
    assert_eq!(names(), ["boot.lock"]);
    assert!(absent(&place.ask(HISTORY).unwrap_err()));
}

/// Nobody asks for `unwanted`: it ends. A word in time keeps it going.
#[test]
fn a_recorder_ends_once_nobody_wants_it() {
    let (scratch, place) = Scratch::new("unwanted");
    let idle = Duration::from_millis(600);
    let run = std::thread::spawn(move || Recorder::run(place, TICK, idle));
    let place = scratch.place();
    eventually(|| place.ask(WANTED).ok());
    let start = Instant::now();
    while start.elapsed() < idle * 2 { place.ask(WANTED).unwrap(); std::thread::sleep(TICK); }
    assert!(!run.is_finished(), "still wanted");
    run.join().unwrap().unwrap();
    assert!(!place.socket().exists());
}

/// `~/.dispatch` removed by hand: it ends too, and does not make the folder again.
#[test]
fn a_recorder_ends_when_its_folder_goes() {
    let (scratch, place) = Scratch::new("gone");
    let run = std::thread::spawn(move || Recorder::run(place, TICK, LONG));
    let place = scratch.place();
    eventually(|| read(&place));
    fs::remove_dir_all(scratch.0.join(".dispatch")).unwrap();
    run.join().unwrap().unwrap();
    // One that starts late finds nothing to record into.
    assert_eq!(Recorder::run(scratch.place(), TICK, LONG).unwrap_err().kind(), io::ErrorKind::NotFound);
    assert!(!scratch.0.join(".dispatch").exists());
}

/// A client that says nothing, or something unknown, does not stop it, and is not a helper that wants it.
#[test]
fn a_silent_client_is_let_go() {
    let (scratch, place) = Scratch::new("silent");
    let run = std::thread::spawn(move || Recorder::run(place, TICK, LONG));
    let place = scratch.place();
    eventually(|| read(&place));
    let silent = place.at(|path| UnixStream::connect(path)).unwrap();
    assert!(!eventually(|| read(&place).filter(|points| !points.is_empty())).is_empty());
    drop(silent);
    place.ask(QUIT).unwrap();
    run.join().unwrap().unwrap();
}

/// A folder others may write to is not used.
#[test]
fn a_folder_open_to_others_is_refused() {
    let (scratch, place) = Scratch::new("open");
    fs::create_dir_all(&place.folder).unwrap();
    fs::set_permissions(&place.folder, fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(Recorder::run(place, TICK, LONG).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    drop(scratch);
}
