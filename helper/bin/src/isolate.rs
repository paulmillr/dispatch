//! Offline, read-only macOS agent runs. Only the tool, its arguments and one
//! workspace are supplied by the caller. Never retry an unsandboxed command.
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

// Parameter values are paths, never profile source. dyld-support is the OS
// bootstrap policy. Missing profile support must prevent execution.
const POLICY: &str = r#"
(version 1)
(deny default)
(import "dyld-support.sb")
(allow process-exec (literal (param "TOOL")) (subpath "/bin") (subpath "/usr/bin"))
(allow process-fork)
(allow sysctl-read)
(allow file-read* file-map-executable file-test-existence (literal "/private/var/select/sh") (literal (param "TOOL"))
    (subpath "/System/Library") (subpath "/usr/lib") (subpath "/usr/share")
    (subpath "/usr/bin") (subpath "/bin") (literal "/dev/null") (literal "/dev/urandom"))
(allow file-read* file-test-existence (subpath (param "WORK")))
(allow file-write-data (literal "/dev/null"))
"#;

pub(crate) fn run(args: &[OsString]) -> io::Result<i32> {
    let [workspace, tool, arguments @ ..] = args else {
        return Err(io::Error::other(
            "usage: dispatch-helper isolate WORKSPACE /absolute/path/to/agent [ARGS...]",
        ));
    };
    let work = Path::new(workspace).canonicalize()?;
    if !work.is_dir()
        || work.parent().is_none()
        || std::env::var_os("HOME")
            .and_then(|h| Path::new(&h).canonicalize().ok())
            .as_ref()
            == Some(&work)
        || !Path::new(tool).is_absolute()
    {
        return Err(io::Error::other(
            "choose a project directory and an absolute agent executable",
        ));
    }
    let tool = Path::new(tool).canonicalize()?;
    if !tool.is_file() {
        return Err(io::Error::other("agent must be a file"));
    }
    let parameter = |key: &str, path: &Path| -> io::Result<String> {
        let path = path.to_str().ok_or(io::ErrorKind::InvalidInput)?;
        Ok(format!("{key}={path}"))
    };
    // Only the CLI calls this before starting threads. Mark inherited handles
    // close-on-exec before making a fresh pipe so the agent has no host sockets.
    let handles = std::fs::read_dir("/dev/fd")?;
    for entry in handles {
        let fd: i32 = entry?
            .file_name()
            .to_string_lossy()
            .parse()
            .map_err(io::Error::other)?;
        if fd > 2 {
            crate::cli::inherit(fd, false)?;
        }
    }
    let (reader, writer) = io::pipe()?;
    let mut command = Command::new("/usr/bin/sandbox-exec");
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "en_US.UTF-8")
        .current_dir(&work)
        .arg("-D")
        .arg(parameter("WORK", &work)?)
        .arg("-D")
        .arg(parameter("TOOL", &tool)?)
        .args(["-p", POLICY])
        .arg(tool)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer);
    unsafe extern "C" {
        fn setsid() -> i32;
    }
    // SAFETY: setsid is async-signal-safe and takes no pointers.
    unsafe {
        command.pre_exec(|| {
            if setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    drop(command);
    // No agent terminal. Limit the result and strip terminal control characters
    // before showing output. A result is text to review, never a follow-up command.
    const LIMIT: u64 = 2 * 1024 * 1024;
    let mut bytes = vec![];
    let result = reader.take(LIMIT + 1).read_to_end(&mut bytes);
    if result.is_err() || bytes.len() > LIMIT as usize {
        let _ = child.kill();
        let _ = child.wait();
        result?;
        return Err(io::Error::other("isolated output exceeded 2 MiB"));
    }
    let status = child.wait()?;
    let text: String = String::from_utf8_lossy(&bytes)
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    io::stdout().write_all(text.as_bytes())?;
    Ok(status.code().unwrap_or(1))
}
