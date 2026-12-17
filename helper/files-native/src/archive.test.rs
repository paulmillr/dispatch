use super::*;

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("dispatch-archive-{name}-{}", std::process::id()));
        let _ = remove_tree(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = remove_tree(&self.0);
    }
}

fn stamp(path: &Path, seconds: u64, nanos: u32) {
    let at = UNIX_EPOCH + Duration::new(seconds, nanos);
    File::open(path).unwrap().set_times(fs::FileTimes::new().set_modified(at)).unwrap();
}

fn noise(length: usize) -> Vec<u8> {
    let mut state: u32 = 0x1234_5678;
    (0..length)
        .map(|_| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 16) as u8
        })
        .collect()
}

fn mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn identity(path: &Path) -> FileIdentity {
    let metadata = fs::symlink_metadata(path).unwrap();
    FileIdentity { device: metadata.dev(), inode: metadata.ino() }
}

fn staged(target: &Path, bytes: &[u8]) -> (PathBuf, PathBuf) {
    let staging = target.join(format!("{STAGING}test"));
    stage(&staging, identity(target)).unwrap();
    let archive = staging.join(ARCHIVE);
    fs::write(&archive, bytes).unwrap();
    (archive, staging)
}

fn located(staging: &Path, target: &Path) -> Staging {
    Staging { path: staging.to_owned(), target: target.to_owned(), folder: identity(staging), parent: identity(target) }
}

fn tops(bytes: &[u8]) -> BTreeSet<Vec<u8>> {
    let mut tops = BTreeSet::new();
    let Ok(decoder) = zstd::Decoder::new(bytes, usize::MAX) else { return tops };
    let mut reader = tar::Reader::new(decoder);
    while let Ok(Some(header)) = reader.next() {
        let top = header.name.split(|&b| b == b'/').find(|part| *part != b".").unwrap_or_default();
        tops.insert(top.to_vec());
    }
    tops
}

fn job(archive: &Path, staging: &Path, target: &Path, policy: Policy, names: &BTreeSet<Vec<u8>>) -> UnpackJob {
    let replacements = if policy == Policy::REPLACE {
        names
            .iter()
            .filter_map(|name| {
                let path = target.join(OsStr::from_bytes(name));
                fs::symlink_metadata(&path).ok().map(|metadata| {
                    (name.clone(), FileIdentity { device: metadata.dev(), inode: metadata.ino() })
                })
            })
            .collect()
    } else {
        BTreeMap::new()
    };
    UnpackJob {
        archive: archive.to_owned(),
        staging: located(staging, target),
        policy,
        names: names.clone(),
        replacements,
        stop: Stop::default(),
    }
}

fn unpacked(target: &Path, bytes: &[u8], policy: Policy) -> io::Result<Unpacked> {
    unpacked_as(target, bytes, policy, &tops(bytes))
}

fn unpacked_as(target: &Path, bytes: &[u8], policy: Policy, names: &BTreeSet<Vec<u8>>) -> io::Result<Unpacked> {
    let (archive, staging) = staged(target, bytes);
    let result = unpack(&job(&archive, &staging, target, policy, names));
    assert!(!staging.exists(), "the staging directory is always removed");
    result
}

fn names(directory: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(directory).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

fn packed(root: &Path, entries: &[(&str, &[u8])]) -> Vec<u8> {
    let source = root.join("incoming");
    let mut paths = Vec::new();
    for (name, content) in entries {
        let path = source.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        let top = source.join(Path::new(name).components().next().unwrap());
        if !paths.contains(&top) {
            paths.push(top);
        }
    }
    let archive = root.join("dispatch-pack-incoming.tar.zst");
    pack(&source, &paths, &archive, 250_000, u64::MAX, &Stop::default()).unwrap();
    let bytes = fs::read(&archive).unwrap();
    fs::remove_file(&archive).unwrap();
    remove_tree(&source).unwrap();
    bytes
}

fn originals(target: &Path) {
    fs::create_dir_all(target).unwrap();
    fs::write(target.join("a"), b"original a").unwrap();
    fs::write(target.join("b"), b"original b").unwrap();
}

fn moved_with(
    target: &Path,
    bytes: &[u8],
    policy: Policy,
    hook: impl FnMut(&std::ffi::OsStr) -> io::Result<()> + 'static,
) -> (io::Result<Unpacked>, PathBuf) {
    MOVE.with_borrow_mut(|slot| *slot = Some(Box::new(hook)));
    let (archive, staging) = staged(target, bytes);
    let result = unpack(&job(&archive, &staging, target, policy, &tops(bytes)));
    MOVE.with_borrow_mut(|slot| *slot = None);
    (result, staging)
}

fn stale_b(name: &std::ffi::OsStr) -> io::Result<()> {
    if name == "b" { Err(io::Error::from_raw_os_error(native::ESTALE)) } else { Ok(()) }
}

#[test]
fn a_failed_entry_takes_back_every_entry_moved_before_it() {
    if isolation::isolated() { return; }
    let scratch = Scratch::new("rollback");
    let bytes = packed(&scratch.0, &[("a", b"incoming a"), ("b", b"incoming b")]);
    // Replace: `a` moves in over its original, then `b` fails; `a`'s original comes back and the copy goes.
    for (policy, existing) in [(Policy::REPLACE, true), (Policy::REPLACE, false), (Policy::KEEP, true), (Policy::SKIP, false)] {
        let target = scratch.0.join(format!("target-{policy:?}-{existing}"));
        if existing {
            originals(&target);
        } else {
            fs::create_dir_all(&target).unwrap();
        }
        let (result, staging) = moved_with(&target, &bytes, policy, stale_b);
        let error = result.unwrap_err();
        assert_eq!(error.raw_os_error(), Some(native::ESTALE), "{error}");
        if existing {
            assert_eq!(names(&target), ["a", "b"], "{policy:?}: no copy of `a` stays");
            assert_eq!(fs::read(target.join("a")).unwrap(), b"original a", "{policy:?}");
            assert_eq!(fs::read(target.join("b")).unwrap(), b"original b", "{policy:?}");
        } else {
            assert!(names(&target).is_empty(), "{policy:?}: {:?}", names(&target));
        }
        assert!(!staging.exists(), "{policy:?}: the staging folder is removed");
    }
    // The replaced original's own failure (the listed `b` changed): `b` restored as well as `a`.
    let target = scratch.0.join("target-changed");
    originals(&target);
    let (archive, staging) = staged(&target, &bytes);
    let mut changed = job(&archive, &staging, &target, Policy::REPLACE, &tops(&bytes));
    changed.replacements.get_mut(b"b".as_slice()).unwrap().inode ^= 1;
    let error = unpack(&changed).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(native::ESTALE), "{error}");
    assert_eq!(names(&target), ["a", "b"]);
    assert_eq!(fs::read(target.join("a")).unwrap(), b"original a");
    assert_eq!(fs::read(target.join("b")).unwrap(), b"original b");
    assert!(!staging.exists());
}

#[test]
fn a_rollback_the_target_defeats_names_what_stays_and_keeps_the_hidden_folder() {
    if isolation::isolated() { return; }
    let scratch = Scratch::new("rollback-partial");
    let bytes = packed(&scratch.0, &[("a", b"incoming a"), ("b", b"incoming b")]);
    // Someone renames the copy of `a` before `b` fails: it cannot be taken back, while `a`'s original can.
    let target = scratch.0.join("renamed");
    originals(&target);
    let into = target.clone();
    let (result, staging) = moved_with(&target, &bytes, Policy::REPLACE, move |name| {
        if name == "b" {
            fs::rename(into.join("a"), into.join("a elsewhere")).unwrap();
        }
        stale_b(name)
    });
    let error = result.unwrap_err();
    assert_eq!((error.kind(), error.raw_os_error()), (io::ErrorKind::Other, None), "{error}");
    let message = error.to_string();
    assert!(message.contains("could not be undone in full") && message.contains("the copy of \"a\""), "{message}");
    assert!(message.contains(&staging.display().to_string()), "{message}");
    let visible: Vec<_> = names(&target).into_iter().filter(|name| !name.starts_with(STAGING)).collect();
    assert_eq!(visible, ["a", "a elsewhere", "b"]);
    assert_eq!(fs::read(target.join("a")).unwrap(), b"original a");
    assert_eq!(fs::read(target.join("a elsewhere")).unwrap(), b"incoming a");
    assert_eq!(fs::read(target.join("b")).unwrap(), b"original b");
    assert!(staging.exists(), "the hidden folder stays");
    // Someone puts another file where the copy of `a` was: it stays, and the original goes beside it.
    let target = scratch.0.join("swapped");
    originals(&target);
    let into = target.clone();
    let (result, staging) = moved_with(&target, &bytes, Policy::REPLACE, move |name| {
        if name == "b" {
            fs::rename(into.join("a"), into.join("a elsewhere")).unwrap();
            fs::write(into.join("a"), b"theirs").unwrap();
        }
        stale_b(name)
    });
    let message = result.unwrap_err().to_string();
    assert!(message.contains("the original \"a\" is now \"a 2\""), "{message}");
    assert_eq!(fs::read(target.join("a")).unwrap(), b"theirs", "an entry the copy did not move in is never taken");
    assert_eq!(fs::read(target.join("a 2")).unwrap(), b"original a");
    assert_eq!(fs::read(target.join("b")).unwrap(), b"original b");
    assert!(staging.exists());
}

#[test]
fn a_pack_keeps_the_volumes_reserve_and_stays_within_its_budget() {
    if isolation::isolated() { return; }
    // The reserve is never handed out, whatever the budget.
    assert_eq!(room(RESERVE - 1, u64::MAX).0, 0);
    assert_eq!(room(RESERVE, u64::MAX).0, 0);
    assert_eq!(room(RESERVE + 10, u64::MAX), (10, "not enough free space for the archive"));
    assert_eq!(room(RESERVE + 10, 4).0, 4);
    assert!(room(RESERVE + 10, 4).1.contains("budget"));
    // A pack past its budget fails as a bound and leaves no archive.
    let scratch = Scratch::new("pack-budget");
    let source = scratch.0.join("source");
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("noise"), noise(256 << 10)).unwrap();
    let archive = scratch.0.join("dispatch-pack-budget.tar.zst");
    let error = pack(&source, &[source.join("noise")], &archive, 250_000, 64 << 10, &Stop::default()).unwrap_err();
    assert_eq!((error.kind(), error.raw_os_error()), (io::ErrorKind::QuotaExceeded, None), "{error}");
    assert!(error.to_string().contains("budget"), "{error}");
    assert!(!archive.exists());
    let packed = pack(&source, &[source.join("noise")], &archive, 250_000, 1 << 20, &Stop::default()).unwrap();
    assert!(packed.size > 64 << 10 && packed.size <= 1 << 20, "{packed:?}");
}

fn case_insensitive(directory: &Path) -> bool {
    let probe = directory.join("Case-Probe");
    fs::write(&probe, b"").unwrap();
    let insensitive = directory.join("case-probe").exists();
    fs::remove_file(&probe).unwrap();
    insensitive
}

#[test]
fn a_replaced_original_comes_back_under_its_own_spelling() {
    if isolation::isolated() { return; }
    let scratch = Scratch::new("rollback-spelling");
    if !case_insensitive(&scratch.0) {
        eprintln!("skipped: a case-sensitive file system never matches another spelling");
        return;
    }
    let bytes = packed(&scratch.0, &[("readme.md", b"incoming readme"), ("z", b"incoming z")]);
    // `readme.md` replaces `README.md`, then `z` fails: the original returns as `README.md`, not as `readme.md`.
    let target = scratch.0.join("later");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("README.md"), b"original readme").unwrap();
    fs::write(target.join("z"), b"original z").unwrap();
    let (result, staging) = moved_with(&target, &bytes, Policy::REPLACE, |name| {
        if name == "z" { Err(io::Error::from_raw_os_error(native::ESTALE)) } else { Ok(()) }
    });
    assert_eq!(result.unwrap_err().raw_os_error(), Some(native::ESTALE));
    assert_eq!(names(&target), ["README.md", "z"]);
    assert_eq!(fs::read(target.join("README.md")).unwrap(), b"original readme");
    assert!(!staging.exists());
    // Its own failure (the listed identity changed): it stays `README.md` as well.
    let target = scratch.0.join("own");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("README.md"), b"original readme").unwrap();
    let one = packed(&scratch.0, &[("readme.md", b"incoming readme")]);
    let (archive, staging) = staged(&target, &one);
    let mut changed = job(&archive, &staging, &target, Policy::REPLACE, &tops(&one));
    changed.replacements.get_mut(b"readme.md".as_slice()).unwrap().inode ^= 1;
    assert_eq!(unpack(&changed).unwrap_err().raw_os_error(), Some(native::ESTALE));
    assert_eq!(names(&target), ["README.md"]);
    // And a replace that succeeds leaves the copy under the name it was sent with.
    let target = scratch.0.join("done");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("README.md"), b"original readme").unwrap();
    unpacked(&target, &one, Policy::REPLACE).unwrap();
    assert_eq!(names(&target), ["readme.md"]);
    assert_eq!(fs::read(target.join("readme.md")).unwrap(), b"incoming readme");
}

#[test]
fn a_rollback_never_moves_or_restamps_an_entry_the_user_put_in_place_of_the_copy() {
    if isolation::isolated() { return; }
    let scratch = Scratch::new("rollback-foreign");
    // The archive's folder `d`, 0750 and dated 2001, then `e`.
    let source = scratch.0.join("incoming");
    fs::create_dir_all(source.join("d")).unwrap();
    fs::write(source.join("d/inside.txt"), b"copied").unwrap();
    fs::write(source.join("e"), b"incoming e").unwrap();
    mode(&source.join("d"), 0o750);
    stamp(&source.join("d"), 1_000_000_000, 0);
    let archive = scratch.0.join("dispatch-pack-foreign.tar.zst");
    pack(&source, &[source.join("d"), source.join("e")], &archive, 250_000, u64::MAX, &Stop::default()).unwrap();
    let bytes = fs::read(&archive).unwrap();
    // Before `e` fails, the user moves the copy of `d` away and makes a folder `d` of their own.
    let target = scratch.0.join("target");
    fs::create_dir_all(&target).unwrap();
    let into = target.clone();
    let (result, staging) = moved_with(&target, &bytes, Policy::KEEP, move |name| {
        if name == "e" {
            fs::rename(into.join("d"), into.join("d moved")).unwrap();
            fs::create_dir(into.join("d")).unwrap();
            mode(&into.join("d"), 0o755);
            return Err(io::Error::from_raw_os_error(native::ESTALE));
        }
        Ok(())
    });
    let theirs = target.join("d");
    let before = identity(&theirs);
    let message = result.unwrap_err().to_string();
    assert!(message.contains("\"d\" was replaced after the copy moved in and is left as it is"), "{message}");
    assert_eq!(identity(&theirs), before, "the user's folder stays where it is");
    let metadata = fs::metadata(&theirs).unwrap();
    assert_eq!(metadata.mode() & 0o777, 0o755, "the archive's mode is not applied to it");
    assert_ne!(metadata.mtime(), 1_000_000_000, "nor its time");
    assert!(names(&theirs).is_empty());
    assert_eq!(fs::read(target.join("d moved/inside.txt")).unwrap(), b"copied");
    assert!(staging.exists());
}

#[test]
fn remove_at_handles_deep_directory_tree_with_bounded_fds() {
    let scratch = Scratch::new("deep-remove");
    let mut current = scratch.0.join("deep");
    fs::create_dir(&current).unwrap();
    // 300 levels of one-letter names: deep enough to need bounded descriptors, short enough for the tree's own setup by
    // paths (macOS's PATH_MAX is 1024 bytes; `d0/` … `d299/` was past it).
    for _ in 0..300 {
        current = current.join("d");
        fs::create_dir(&current).unwrap();
    }
    assert!(current.as_os_str().len() < 1000, "{} bytes", current.as_os_str().len());
    fs::write(current.join("leaf.txt"), b"ok").unwrap();
    remove_tree(&scratch.0.join("deep")).unwrap();
    assert!(!scratch.0.join("deep").exists());
}

#[test]
fn unpack_refuses_excessive_nesting_depth() {
    let mut deep_path = Vec::new();
    for i in 0..260 {
        if i > 0 { deep_path.push(b'/'); }
        deep_path.extend_from_slice(b"a");
    }
    let err = components(&deep_path).unwrap_err();
    assert!(err.to_string().contains("nested too deeply"), "{err}");
    let mut ok_path = Vec::new();
    for i in 0..MAX_DEPTH {
        if i > 0 { ok_path.push(b'/'); }
        ok_path.extend_from_slice(b"a");
    }
    assert_eq!(components(&ok_path).unwrap().len(), MAX_DEPTH);
}
