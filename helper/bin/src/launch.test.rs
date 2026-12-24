use super::*;
use std::{fs, os::unix::fs::PermissionsExt};

struct Folders(PathBuf);
impl Drop for Folders {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn program(directory: &Path, text: &str) {
    fs::create_dir_all(directory).unwrap();
    let path = directory.join("pi");
    fs::write(&path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A launcher steps over a Dispatch shim for its own program (any install's, not only this helper's own bytes) to the
/// first real program on PATH; with only a shim there is nothing to run (0.1.9 b5be896b6 launch.test.rs).
#[test]
fn a_launch_steps_over_a_dispatch_shim_to_the_real_program() {
    let root = std::env::temp_dir().join(format!("dispatch-launch-{}", std::process::id()));
    let _cleanup = Folders(root.clone());
    let (shims, other, real) = (root.join("shims"), root.join("other"), root.join("real"));
    program(&shims, "#!/bin/sh\nexec '/helper' 'launch' 'pi' \"$@\"\n");
    program(&other, "#!/bin/sh\nexec \"$DISPATCH_SSH_HELPER\" launch pi --verbose \"$@\"\n");
    program(&real, "#!/bin/sh\necho real\n");
    let path = |folders: &[&Path]| std::env::join_paths(folders).unwrap();

    assert_eq!(locate("pi", &path(&[&shims, &other, &real]), &root).unwrap(), real.join("pi"));
    assert_eq!(locate("pi", &path(&[&real, &shims]), &root).unwrap(), real.join("pi"));
    assert_eq!(locate("pi", &path(&[&shims, &other]), &root).unwrap_err().kind(), io::ErrorKind::NotFound);
}

/// 0.1.9 system/inspect.rs `programs`: another mode class's execute bit does not make it executable by this account.
#[test]
fn a_launch_skips_programs_this_account_cannot_execute() {
    let root=std::env::temp_dir().join(format!("dispatch-launch-rights-{}",std::process::id()));
    let _cleanup=Folders(root.clone());
    let (denied,real)=(root.join("denied"),root.join("real"));
    program(&denied,"#!/bin/sh\n");program(&real,"#!/bin/sh\n");
    fs::set_permissions(denied.join("pi"),fs::Permissions::from_mode(0o641)).unwrap();
    assert_eq!(locate("pi",&std::env::join_paths([&denied,&real]).unwrap(),&root).unwrap(),real.join("pi"));
}
