//! Storage collection beyond builds (0.1.9 hooks/storage.rs `collect`, storage.test.rs).
use super::*;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

fn scratch() -> PathBuf {
    let mut nonce = [0; 16];
    random(&mut nonce).unwrap();
    let path = std::env::temp_dir().join(format!("dispatch-collect-{:x}", u128::from_ne_bytes(nonce)));
    directory(&path).unwrap();
    path
}

/// 0.1.9 storage.test.rs `collection_removes_attachments_older_than_a_day_only`: a chat attachment folder nothing
/// changed for a day goes, unless a queued message still names it; a recent, foreign or unknown one stays.
#[test]
fn attachments_unused_for_a_day_go_unless_queued() {
    let root = scratch();
    let attachments = root.join("attachments");
    directory(&attachments).unwrap();
    let names = ["a".repeat(32), "b".repeat(32), "c".repeat(32), "d".repeat(32), "not-a-folder-of-ours".into(), "e".repeat(32)];
    let [old, recent, touched, shared, other, waiting] = names.map(|name| attachments.join(name));
    for folder in [&old, &recent, &touched, &shared, &other, &waiting] {
        directory(folder).unwrap();
        fs::write(folder.join("diagram.png"), b"\x89PNG\r\n\x1a\n").unwrap();
    }
    // A folder another account could read is not ours to judge: kept.
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o755)).unwrap();
    // A queued message still names this one, its slashes escaped as JSON may write them.
    let queue = root.join("state/queue");
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&queue).unwrap();
    let named = format!("{{\"path\":\"\\/home\\/sam\\/.dispatch\\/attachments\\/{}\\/diagram.png\"}}", "e".repeat(32));
    fs::write(queue.join("0".repeat(32) + ".q"), named).unwrap();
    let days = std::time::SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
    let hours = std::time::SystemTime::now() - Duration::from_secs(3 * 60 * 60);
    for (folder, file, at) in [(&old, days, days), (&recent, hours, hours), (&touched, days, hours), (&shared, days, days), (&other, days, days), (&waiting, days, days)] {
        fs::File::open(folder.join("diagram.png")).unwrap().set_modified(file).unwrap();
        fs::File::open(folder).unwrap().set_modified(at).unwrap();
    }
    sweep(&root);
    assert!(!old.exists());
    assert!(recent.exists());
    assert!(touched.exists(), "the newest time in the folder counts");
    assert!(shared.exists());
    assert!(other.exists());
    assert!(waiting.exists(), "a queued message's attachments wait with it");
    fs::remove_dir_all(root).unwrap();
}

/// 0.1.9 storage.rs `run`: a helper's run folder (native/startup.rs `native-<pid>-<n>`: its `lock` and generated shell
/// startup folders) whose helper is gone (no one holds its lock) goes; a live one, or one holding anything else,
/// stays, as do folders of other shapes and one made within the minute (its helper may not hold its lock yet).
#[test]
fn run_folders_of_gone_helpers_go_and_live_or_unknown_ones_stay() {
    let root = scratch();
    let run = root.join("run");
    directory(&run).unwrap();
    let folder = |name: &str, extra: bool, old: bool| {
        let path = run.join(name);
        directory(&path).unwrap();
        fs::File::options().write(true).create_new(true).mode(0o600).open(path.join("lock")).unwrap();
        let variant = path.join("f".repeat(64));
        directory(&variant).unwrap();
        fs::write(variant.join(".zshrc"), b"# startup").unwrap();
        if extra { fs::write(path.join("notes.txt"), b"?").unwrap(); }
        if old { fs::File::open(&path).unwrap().set_modified(std::time::SystemTime::now() - Duration::from_secs(120)).unwrap(); }
        path
    };
    let (gone, live, unknown, starting) =
        (folder("native-111-0", false, true), folder("native-222-0", false, true), folder("native-333-0", true, true), folder("native-555-0", false, false));
    let other = run.join("444");
    directory(&other).unwrap();
    let held = fs::File::open(live.join("lock")).unwrap();
    assert_eq!(unsafe { flock(held.as_raw_fd(), 2 | 4) }, 0);
    sweep(&root);
    assert_eq!([gone.exists(), live.exists(), unknown.exists(), other.exists(), starting.exists()], [false, true, true, true, true]);
    drop(held);
    fs::remove_dir_all(root).unwrap();
}

/// A folder is removed only while its path still names the folder that was checked (0.1.11's anchor): one put in its
/// place after the check stays, and so does whatever the checked one held.
#[test]
fn a_folder_replaced_after_its_check_is_not_removed() {
    let root = scratch();
    let (checked, moved) = (root.join("checked"), root.join("moved"));
    fs::DirBuilder::new().mode(0o700).create(&checked).unwrap();
    fs::write(checked.join("lock"), b"").unwrap();
    let anchor = native::pinned(&checked).unwrap();
    fs::rename(&checked, &moved).unwrap();
    fs::DirBuilder::new().mode(0o700).create(&checked).unwrap();
    fs::write(checked.join("other"), b"kept").unwrap();
    assert_eq!(anchored(&checked, &anchor).map_err(|e| e.kind()), Err(io::ErrorKind::PermissionDenied));
    assert_eq!(fs::read(checked.join("other")).unwrap(), b"kept");
    anchored(&moved, &anchor).unwrap();
    assert!(!moved.exists());
    fs::remove_dir_all(&root).unwrap();
}
