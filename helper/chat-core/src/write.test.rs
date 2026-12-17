use super::*;

// One writer, repeatedly enabling and disabling the same managed file. No timestamp assumptions:
// a transaction must accept the original it displaced, whatever the file system's clock resolution.
#[test]
fn checked_replacements_preserve_the_authorized_file() {
    let root = std::env::temp_dir().join(format!("chat-write-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("settings.json");
    let mut before = b"{\"hooks\":true}".to_vec();
    write(&path, &before, 0o600, Expected::Absent, None, None).unwrap();
    for round in 0..128 {
        let expected = Guard::from(metadata(std::fs::metadata(&path).unwrap()).unwrap());
        let after = format!("{{\"hooks\":{}}}", round % 2 == 0).into_bytes();
        write(
            &path,
            &after,
            0o600,
            Expected::Same(expected),
            None,
            Some(&before),
        )
        .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), after);
        before = after;
    }
    assert_eq!(std::fs::read(&path).unwrap(), before);
    std::fs::remove_dir_all(&root).unwrap();
}
