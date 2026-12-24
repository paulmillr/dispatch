//! Release stamps on published builds (upstream executable.test.rs).
use super::*;

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let mut nonce = [0; 16];
        random(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(format!("dispatch-executable-{:x}", u128::from_ne_bytes(nonce)));
        directory(&path).unwrap();
        directory(&path.join("bin")).unwrap();
        Self(path)
    }
    fn publish(&self, bytes: &[u8]) -> PathBuf {
        self.release(bytes, None)
    }
    /// Publishes a build stamped with `release`, as an app of that version does.
    fn release(&self, bytes: &[u8], release: Option<&str>) -> PathBuf {
        let bin = self.0.join("bin");
        let _lock = advisory(&bin.join(".lock"), Instant::now() + Duration::from_secs(30)).unwrap();
        publish(&bin, bytes, release).unwrap();
        bin.join("dispatch-helper")
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Image(std::cell::Cell<usize>, Vec<u8>);
impl Image {
    fn read(&self) -> io::Result<Vec<u8>> {
        self.0.set(self.0.get() + 1);
        Ok(self.1.clone())
    }
}

#[test]
fn versions_compare_numerically_and_unstamped_builds_are_oldest() {
    assert!(newer(Some("0.1.10"), Some("0.1.9")));
    assert!(newer(Some("1.0"), Some("0.99.99")));
    assert!(!newer(Some("0.1.6"), Some("0.1.6.0")));
    assert!(!newer(Some("0.1.5"), Some("0.1.6")));
    assert!(newer(Some("0.1.5"), None));
    assert!(!newer(None, Some("0.1.5")));
    assert!(!newer(None, None));
    // An unreadable stamp is no stamp: never newer, and anything readable beats it.
    assert!(!newer(Some("1.0-beta"), Some("0.1.5")));
    assert!(newer(Some("0.0.1"), Some("x")));
    assert!(!newer(Some("1.2.3.4.5"), None));
}

#[test]
fn an_older_version_never_takes_the_link_from_a_newer_one() {
    // Another device's newer app published first; an older app connecting later stores its build
    // (its running helper and anything it launched directly still use it) but leaves the link.
    let scratch = Scratch::new();
    let stable = scratch.release(b"new", Some("0.1.7"));
    let newest = stable.canonicalize().unwrap();
    assert_eq!(fs::read_to_string(newest.with_file_name("release")).unwrap(), "0.1.7\n");
    scratch.release(b"old", Some("0.1.6"));
    assert_eq!(stable.canonicalize().unwrap(), newest);
    // An unstamped build (an app from before stamps) yields too.
    scratch.publish(b"legacy");
    assert_eq!(stable.canonicalize().unwrap(), newest);
    assert_eq!(fs::read_dir(scratch.0.join("bin/launchers")).unwrap().count(), 3);
    // A newer one still takes over, and the same version relinks as before: the last one wins.
    scratch.release(b"newer", Some("0.2"));
    assert_eq!(fs::read(&stable).unwrap(), b"newer");
    scratch.release(b"rebuilt", Some("0.2.0"));
    assert_eq!(fs::read(&stable).unwrap(), b"rebuilt");
    scratch.release(b"newer", Some("0.2"));
    assert_eq!(fs::read(&stable).unwrap(), b"newer");
}

#[test]
fn a_stamped_build_replaces_an_unstamped_link() {
    let scratch = Scratch::new();
    let stable = scratch.publish(b"legacy");
    assert!(!stable.canonicalize().unwrap().with_file_name("release").exists());
    scratch.release(b"stamped", Some("0.1.6"));
    assert_eq!(fs::read(&stable).unwrap(), b"stamped");
    // A link that names no published build (a legacy copy, a foreign target) is always replaced.
    let foreign = scratch.0.join("foreign");
    fs::write(&foreign, b"foreign").unwrap();
    let bin = scratch.0.join("bin");
    fs::remove_file(bin.join("dispatch-helper")).unwrap();
    symlink(&foreign, bin.join("dispatch-helper")).unwrap();
    scratch.release(b"old", Some("0.0.1"));
    assert_eq!(fs::read(&stable).unwrap(), b"old");
}

#[test]
fn a_known_older_build_keeps_the_newer_link_and_still_returns_the_stable_path() {
    let scratch = Scratch::new();
    let bin = scratch.0.join("bin");
    let image = Image(std::cell::Cell::new(0), b"old".to_vec());
    let mut memo = None;
    let stable = resolve(&bin, &mut memo, &|| image.read(), Some("0.1.6")).unwrap();
    assert_eq!(fs::read(&stable).unwrap(), b"old");
    scratch.release(b"new", Some("0.1.7"));
    // The stable path, which runs the newer build, without relinking or reading the image again.
    assert_eq!(resolve(&bin, &mut memo, &|| image.read(), Some("0.1.6")).unwrap(), stable);
    assert_eq!(fs::read(&stable).unwrap(), b"new");
    assert_eq!(image.0.get(), 1);
    // Once the newer build's link is gone (say, removed by hand), the older one links again.
    fs::remove_file(&stable).unwrap();
    assert_eq!(resolve(&bin, &mut memo, &|| image.read(), Some("0.1.6")).unwrap(), stable);
    assert_eq!(fs::read(&stable).unwrap(), b"old");
}

/// 0.1.9 hooks/storage.rs `collect`: under bin/versions and bin/launchers a build nothing used for a day is removed; one used
/// within the day, one a running helper holds (its folder's `lock`, shared) and the linked one stay (main 309: the Lima
/// fixture's disk filled with 64 versions and 59 launchers).
#[test]
fn builds_unused_for_a_day_go_and_used_held_or_linked_ones_stay() {
    let scratch = Scratch::new();
    let bin = scratch.0.join("bin");
    let linked = fs::canonicalize(scratch.publish(b"linked build")).unwrap().parent().unwrap().to_path_buf();
    let past = std::time::SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
    let age = |folder: &Path| {
        for entry in fs::read_dir(folder).unwrap() { fs::File::open(entry.unwrap().path()).unwrap().set_modified(past).unwrap(); }
        fs::File::open(folder).unwrap().set_modified(past).unwrap();
    };
    let build = |store: &str, digit: char, old: bool| {
        directory(&bin.join(store)).unwrap();
        let folder = bin.join(store).join(std::iter::repeat_n(digit, 64).collect::<String>());
        directory(&folder).unwrap();
        fs::File::create(folder.join("dispatch-helper")).unwrap();
        if old { age(&folder) }
        folder
    };
    let (version, launcher, recent) = (build("versions", 'a', true), build("launchers", 'b', true), build("versions", 'c', false));
    let held = build("versions", 'd', false);
    let lock = fs::File::options().read(true).write(true).create(true).mode(0o600).open(held.join("lock")).unwrap();
    assert_eq!(unsafe { flock(lock.as_raw_fd(), 1 | 4) }, 0);
    age(&held);
    age(&linked);
    sweep(&scratch.0);
    assert_eq!([version.exists(), launcher.exists(), recent.exists(), held.exists(), linked.exists()], [false, false, true, true, true]);
}
