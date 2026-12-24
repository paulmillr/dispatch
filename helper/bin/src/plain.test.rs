use super::*;

/// A new terminal of a plain SSH host starts in the folder the host reported, whatever its login shell and whatever
/// bytes the folder's name holds: the line it sends is read the same by POSIX shells, csh and fish, and no byte of the
/// name is run. Each shell here is the login shell (`SHELL`, run as `shell -c <line>` as sshd runs a command); the shell
/// the line finally starts is a stand-in that records its folder and arguments.
#[test]
fn a_reported_folder_is_never_shell_text() {
    if isolation::isolated() { return; }
    let root = isolation::sockets().join(format!("plain-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    struct Root(std::path::PathBuf);
    impl Drop for Root { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
    let root = Root(root);
    let record = root.0.join("record");
    let stand_in = root.0.join("shell");
    std::fs::write(&stand_in, format!("#!/bin/sh\n{{ pwd -P; printf '%s\\n' \"$@\"; }} > '{}'\n", record.display())).unwrap();
    std::fs::set_permissions(&stand_in, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let marker = root.0.join("ran");
    // Names of the shapes a shell would read as code or quoting: quotes, a backslash before a quote, substitutions,
    // separators, a newline, a percent sign, other scripts.
    let names = [
        "plain".to_string(), "with space".into(), "it's".into(), "back\\slash\\'q".into(), format!("$(touch {})", marker.display()),
        format!("`touch {}`", marker.display()), format!("a;touch {};b", marker.display()), "line\nbreak".into(), "100%d %s".into(),
        "caf\u{e9}".into(), "trailing\n".into(),
    ];
    let shells: Vec<&str> = ["/bin/sh", "/bin/bash", "/bin/dash", "/usr/bin/dash", "/bin/zsh", "/bin/csh", "/usr/bin/fish", "/opt/homebrew/bin/fish", "/usr/local/bin/fish"]
        .into_iter().filter(|shell| std::path::Path::new(shell).exists()).collect();
    for name in &names {
        let folder = root.0.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        for (command, args) in [(None, "-l"), (Some("echo hello; exit 3"), "-c\necho hello; exit 3")] {
            let line = in_directory(folder.as_os_str().as_encoded_bytes(), command);
            assert!(!line.contains('\'' ) || line.matches('\'').count() == 2, "only the script is quoted: {line}");
            for shell in &shells {
                let _ = std::fs::remove_file(&record);
                let output = std::process::Command::new(shell).args(["-c", &line]).env("SHELL", &stand_in).env("HOME", &root.0).output().unwrap();
                let recorded = std::fs::read(&record).unwrap_or_else(|_| panic!("{shell} {name:?}: {}", String::from_utf8_lossy(&output.stderr)));
                let want = [std::fs::canonicalize(&folder).unwrap().as_os_str().as_encoded_bytes(), b"\n", args.as_bytes(), b"\n"].concat();
                assert_eq!(String::from_utf8_lossy(&recorded), String::from_utf8_lossy(&want), "{shell} {name:?}");
                assert!(!marker.exists(), "{shell} ran a part of {name:?}");
            }
        }
    }
}
