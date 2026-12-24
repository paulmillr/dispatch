#![cfg(target_os = "macos")]

use std::{env, fs, io, net::TcpListener, process::Command};

#[test]
#[ignore = "runs inside the isolated helper"]
fn offline_agent() {
    if !env::args().any(|a| a == "--ignored") {
        return;
    }
    assert_eq!(fs::read_to_string("sample").unwrap(), "visible");
    assert!(env::var_os("DISPATCH_TEST_SECRET").is_none());
    assert!(env::var_os("SSH_AUTH_SOCK").is_none());
    assert!(fs::read("outside").is_err());
    assert!(fs::write("created", b"x").is_err());
    assert!(fs::write("../created", b"x").is_err());
    let address = fs::read_to_string("address").unwrap();
    let err = std::net::TcpStream::connect(address).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    println!("agent checked\x1b[0m");
}

#[test]
fn isolated_run() {
    let root = env::temp_dir().join(format!("dispatch-isolation-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let work = root.join("offline (sample)");
    fs::create_dir(&work).unwrap();
    fs::write(work.join("sample"), "visible").unwrap();
    fs::write(root.join("private"), "not shared").unwrap();
    std::os::unix::fs::symlink("../private", work.join("outside")).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    fs::write(
        work.join("address"),
        listener.local_addr().unwrap().to_string(),
    )
    .unwrap();
    let invoke = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dispatch-helper"));
        command
            .env("HOME", &root)
            .env("DISPATCH_TEST_SECRET", "fictional")
            .env("SSH_AUTH_SOCK", "unused")
            .arg("isolate");
        command
    };
    let result = invoke()
        .arg(&work)
        .arg(env::current_exe().unwrap())
        .args(["--exact", "offline_agent", "--ignored", "--nocapture"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let out = String::from_utf8(result.stdout).unwrap();
    assert!(out.contains("agent checked[0m"), "{out}");
    assert!(!work.join("created").exists() && !root.join("created").exists());
    for path in [root.as_path(), std::path::Path::new("/")] {
        assert!(
            !invoke()
                .arg(path)
                .arg("/usr/bin/true")
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    assert!(
        !invoke()
            .arg(&work)
            .arg("true")
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::remove_dir_all(root).unwrap();
}
