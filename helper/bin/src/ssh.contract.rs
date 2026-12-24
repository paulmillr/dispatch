use crate::ssh::{Exit, State, Transport};
pub(super) use crate::ssh::wait;
use std::{io::{Read, Write}, os::fd::AsRawFd, path::PathBuf};

pub(super) fn quote(text: &str) -> String { format!("'{}'", text.replace('\'', "'\\''")) }

pub(super) fn root(name: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!("dispatch-ssh-{}-{}-{name}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    root
}

/// The exact captured binary (a real helper capture, 113 KB: more than a pipe holds) crosses the channel both ways, while
/// writes and reads apply backpressure.
pub(super) fn duplex(transport: &dyn Transport) {
    let bytes = (0..131072).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    let mut other = wait(transport.exec("exec cat".into())).unwrap();
    let mut channel = wait(transport.exec("exec cat".into())).unwrap();
    assert_eq!(wait(other.lease.close()).unwrap(), Exit::Cancelled);
    assert_eq!(wait(other.lease.close()).unwrap(), Exit::Cancelled);
    assert_eq!(other.lease.state().unwrap(), State { exit: Some(Exit::Cancelled), stderr: vec![] });
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let (mut sent, mut got, mut buffer) = (0, Vec::new(), [0u8; 8192]);
        for _ in 0.. {
            if sent < bytes.len() {
                match channel.output.write(&bytes[sent..]) {
                    Ok(0) => panic!("transport write ended"),
                    Ok(count) => sent += count,
                    Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => {}
                    Err(error) => panic!("{error}"),
                }
            }
            match channel.input.read(&mut buffer) {
                Ok(0) => panic!("transport read ended: {:?}", channel.lease.state().unwrap()),
                Ok(count) => got.extend_from_slice(&buffer[..count]),
                Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => {}
                Err(error) => panic!("{error}"),
            }
            if got.len() >= bytes.len() { break; }
            crate::io::wait(&[(channel.input.as_raw_fd(), false), (if sent < bytes.len() { channel.output.as_raw_fd() } else { -1 }, true), (channel.lease.fd(), false)], None);
        }
        assert_eq!(got, bytes);
        assert_eq!(channel.lease.state().unwrap(), State { exit: None, stderr: vec![] });
    }));
    if let Err(panic) = result { let _ = wait(channel.lease.close()); std::panic::resume_unwind(panic); }
    let (mut input, mut lease) = channel.finish().unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut byte = [0];
        for _ in 0.. {
            match input.read(&mut byte) {
                Ok(0) => break,
                Ok(_) => panic!("bytes followed the complete captured stream"),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => crate::io::wait(&[(input.as_raw_fd(), false), (lease.fd(), false)], None),
                Err(error) => panic!("{error}"),
            };
        }
        for _ in 0.. {
            if lease.state().unwrap().exit.is_some() { break; }
            crate::io::wait(&[(lease.fd(), false)], None);
        }
        assert_eq!(lease.state().unwrap(), State { exit: Some(Exit::Status(0)), stderr: vec![] });
    }));
    let exit = wait(lease.close()).unwrap();
    if let Err(panic) = result { std::panic::resume_unwind(panic); }
    assert_eq!(exit, Exit::Status(0));
    assert_eq!(wait(lease.close()).unwrap(), Exit::Status(0));
}

pub(super) fn diagnostics(transport: &dyn Transport) {
    let root = root("diagnostics");
    let file = root.join("error");
    let small = include_bytes!("../fixtures/order/topology.json").as_slice();
    let payload = (0..131072).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    let large = payload.as_slice();
    for bytes in [small, large] {
        std::fs::write(&file, bytes).unwrap();
        let mut channel = wait(transport.exec(format!("cat {} >&2; exit 7", quote(file.to_str().unwrap())))).unwrap();
        for _ in 0.. {
            if channel.lease.state().unwrap().exit.is_some() { break; }
            crate::io::wait(&[(channel.lease.fd(), false)], None);
        }
        assert_eq!(channel.lease.state().unwrap(), State { exit: Some(Exit::Status(7)), stderr: bytes[..bytes.len().min(65_536)].to_vec() });
        // Input EOF to a command that already ended is no error on any system (bootstrap's launch does it).
        let (_, mut lease) = channel.finish().unwrap();
        assert_eq!(wait(lease.close()).unwrap(), Exit::Status(7));
    }
    std::fs::remove_dir_all(root).unwrap();
}

