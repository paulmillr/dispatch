//! A program a test runs where a real agent, launcher or shell would run: this test binary under another name. Darwin
//! shows no environment of a platform binary (`/bin/sleep`, `/bin/sh`, `/usr/bin/ssh`: KERN_PROCARGS2 holds only their
//! arguments) and kills a copy of one placed elsewhere (a `claude` copied from `/bin/sleep` ends with SIGKILL as it
//! starts), so a test whose helper reads its stand-in's environment, or names it, runs one of these instead.
//!
//! Run, a stand-in never reaches the test harness: a start function (`START`, which the loader runs before `main`)
//! sees the marker beside it and acts. Its first argument a file that exists, it becomes `/bin/sh` running that
//! script with the rest (`stand-in script ARGS`, as `/bin/sh script ARGS`); otherwise it waits (`stand-in ARGS`, as
//! `sleep`) until it is killed, or 120 s at most.
use std::path::{Path, PathBuf};

/// `folder/name`, this test binary (a clone where the filesystem has them), marked as a stand-in.
pub(crate) fn stand_in(folder: &Path, name: &str) -> PathBuf {
    let program = folder.join(name);
    let own = std::env::current_exe().unwrap();
    // A hard link where it works on Linux (the same inode: the executable's path is the one it was started by); a
    // copy elsewhere (APFS clones it).
    if !(cfg!(target_os = "linux") && std::fs::hard_link(&own, &program).is_ok()) { std::fs::copy(&own, &program).unwrap(); }
    std::fs::write(marker(&program), b"").unwrap();
    program
}

fn marker(program: &Path) -> PathBuf {
    let mut marker = program.as_os_str().to_owned();
    marker.push(".stand-in");
    marker.into()
}

#[used]
#[cfg_attr(target_vendor = "apple", unsafe(link_section = "__DATA,__mod_init_func"))]
#[cfg_attr(target_os = "linux", unsafe(link_section = ".init_array"))]
static START: extern "C" fn(i32, *const *const std::ffi::c_char) = start;

/// The loader passes the arguments to start functions on both systems (std may not have read them yet on Linux).
extern "C" fn start(count: i32, arguments: *const *const std::ffi::c_char) {
    let Ok(own) = std::env::current_exe() else { return };
    if !marker(&own).exists() { return }
    use std::os::unix::{ffi::OsStrExt, process::CommandExt};
    // For a test that takes the file away: until here the loader still reads it, and the program dies without it.
    if let Some(ready) = std::env::var_os("STAND_IN_READY") { let _ = std::fs::write(ready, b""); }
    let arguments: Vec<std::ffi::OsString> = (1..usize::try_from(count).unwrap_or(0))
        // SAFETY: the loader's argv holds `count` valid C strings.
        .map(|at| std::ffi::OsStr::from_bytes(unsafe { std::ffi::CStr::from_ptr(*arguments.add(at)) }.to_bytes()).to_owned())
        .collect();
    if arguments.first().is_some_and(|script| Path::new(script).is_file()) {
        let error = std::process::Command::new("/bin/sh").args(&arguments).exec();
        eprintln!("stand-in: /bin/sh: {error}");
        std::process::exit(127);
    }
    std::thread::sleep(std::time::Duration::from_secs(120));
    std::process::exit(0);
}
