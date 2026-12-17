use super::*;

// Mutate only in the interval between validation and atomic exchange. The transaction must roll back
// the unauthorized object, including same-size content changes whose mtime was restored by the writer.
#[test]
fn checked_replacements_reject_changed_targets() {
    use std::os::unix::fs::PermissionsExt;
    for change in ["inode", "content", "size", "kind", "mode", "symlink"] {
        let root = std::env::temp_dir().join(format!("chat-race-{}-{change}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("settings.json");
        let before = b"original";
        std::fs::write(&path, before).unwrap();
        let original = std::fs::metadata(&path).unwrap();
        let expected = Expected::Same(Guard::from(metadata(original.clone()).unwrap()));
        let result = replace(
            &path,
            b"installed",
            0o600,
            expected,
            None,
            Some(before),
            |parent, temporary, name| {
                match change {
                    "inode" => {
                        std::fs::rename(&path, root.join("saved")).unwrap();
                        std::fs::write(&path, before).unwrap();
                    }
                    "content" | "size" => {
                        std::fs::write(
                            &path,
                            if change == "content" {
                                b"modified".as_slice()
                            } else {
                                b"longer content".as_slice()
                            },
                        )
                        .unwrap();
                        File::open(&path)
                            .unwrap()
                            .set_times(
                                std::fs::FileTimes::new()
                                    .set_modified(original.modified().unwrap()),
                            )
                            .unwrap();
                    }
                    "mode" => std::fs::set_permissions(
                        &path,
                        std::fs::Permissions::from_mode((original.mode() & 0o7777) ^ 0o100),
                    )
                    .unwrap(),
                    "kind" => {
                        std::fs::remove_file(&path).unwrap();
                        std::fs::create_dir(&path).unwrap();
                    }
                    "symlink" => {
                        std::fs::remove_file(&path).unwrap();
                        std::os::unix::fs::symlink(root.join("saved"), &path).unwrap();
                    }
                    _ => unreachable!(),
                }
                native::exchange(parent, temporary, name)
            },
        );
        assert!(result.is_err(), "{change} must be rejected");
        let kind = metadata(std::fs::symlink_metadata(&path).unwrap()).unwrap().kind;
        let wanted_kind = match change {
            "kind" => FileKind::DIRECTORY,
            "symlink" => FileKind::SYMLINK,
            _ => FileKind::FILE,
        };
        let actual = if kind == FileKind::DIRECTORY {
            b"directory".to_vec()
        } else if change == "symlink" {
            std::fs::read_link(&path)
                .unwrap()
                .file_name()
                .unwrap()
                .as_encoded_bytes()
                .to_vec()
        } else {
            std::fs::read(&path).unwrap()
        };
        let wanted = match change {
            "kind" => b"directory".as_slice(),
            "symlink" => b"saved".as_slice(),
            "content" => b"modified".as_slice(),
            "size" => b"longer content".as_slice(),
            _ => before.as_slice(),
        };
        let mut names: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        let mut expected = vec!["settings.json".to_string()];
        if change == "inode" {
            expected.push("saved".to_string());
            expected.sort();
        }
        assert_eq!(
            (kind, actual, names),
            (wanted_kind, wanted.to_vec(), expected),
            "{change}: rollback and owned-temp cleanup"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[test]
fn checked_replacements_keep_the_installers_before_bytes() {
    let root = std::env::temp_dir().join(format!("chat-before-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("settings.json");
    // Model a metadata guard that cannot distinguish these equal-size writes. Authorization still
    // belongs to the installer's original read, never the later snapshot taken by the disk worker.
    std::fs::write(&path, b"modified").unwrap();
    let expected = Guard::from(metadata(std::fs::metadata(&path).unwrap()).unwrap());
    let result = write(
        &path,
        b"installed",
        0o600,
        Expected::Same(expected),
        None,
        Some(b"original"),
    );
    assert!(
        result.is_err(),
        "different authorized content must be rejected even when metadata matches"
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"modified");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn guard_checks_every_supplied_metadata_field() {
    let original = metadata(std::fs::metadata(std::env::temp_dir()).unwrap()).unwrap();
    let guard = Guard::from(original.clone());
    let mut values = vec![original.clone(); 7];
    values[1].kind = FileKind::OTHER;
    values[2].size = original.size.wrapping_add(1);
    values[3].device = original.device.wrapping_add(1);
    values[4].inode = original.inode.wrapping_add(1);
    values[5].modified_ns = original.modified_ns.wrapping_add(1);
    values[6].changed_ns = original.changed_ns.wrapping_add(1);
    assert_eq!(
        values
            .iter()
            .map(|value| guard.matches(value))
            .collect::<Vec<_>>(),
        vec![true, false, false, false, false, false, false]
    );
}
