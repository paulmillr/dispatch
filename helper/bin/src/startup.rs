//! Where the helpers ssh installs on hosts come from (the pane startup it once held is core's system/startup.rs).
mod shell;
pub(crate) mod tmux;
pub use shell::{Integration, bundle, login, prepare, reentry, resources, started};
use messages::api::SshPayload;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// The helpers to install on hosts when ssh.open names none (hosts typed in panes, `dispatch-helper ssh`): the files of
/// the `helper` directory the app ships them in, each named by its platform (`darwin-universal`, `linux-aarch64`,
/// `linux-x86_64`, as ssh.open's payload; `<platform>.gz` gzipped, as the iPhone ships them: App Store Connect refuses a
/// Mach-O file that is not a bundle's executable, and bootstrap expands it): the app bundle's `Contents/Resources/helper`,
/// else the one beside `executable` (the Mac helper's Resources, the iPhone's app, a build that has one); without one,
/// `executable` for its own platform.
pub fn payloads(executable: &Path) -> io::Result<Vec<SshPayload>> {
    let payload = |name: &std::ffi::OsStr, path: &Path| {
        let name = name.to_string_lossy();
        SshPayload { platform: name.strip_suffix(".gz").unwrap_or(&name).into(), path: path.as_os_str().as_bytes().to_vec() }
    };
    let shipped = bundle(executable).map(|c| c.join("Resources/helper")).into_iter().chain(executable.parent().map(|d| d.join("helper")));
    for directory in shipped {
        let mut files: Vec<PathBuf> = std::fs::read_dir(&directory).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
        files.sort();
        if !files.is_empty() {
            return Ok(files.iter().filter_map(|p| Some(payload(p.file_name()?, p))).collect());
        }
    }
    let own = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64" | "x86_64") => "darwin-universal",
        ("linux", "aarch64") => "linux-aarch64",
        ("linux", "x86_64") => "linux-x86_64",
        _ => return Err(io::Error::new(io::ErrorKind::Unsupported, "no helper payload for this platform")),
    };
    Ok(vec![payload(own.as_ref(), executable)])
}

#[cfg(test)]
#[path = "startup.test.rs"]
mod tests;
