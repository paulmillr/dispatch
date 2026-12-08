//! Who may read a tmux control stream's commands: a terminal's foreground job is admitted only when it reads for a tmux
//! client or a known transport, never the terminal's shell or another program whose output spelled the stream.
use super::*;
use messages::api::SshProcess;

fn member(pid: u32, parent: u32, executable: &str) -> Snapshot {
    Snapshot { process: SshProcess { pid, executable: executable.into(), ..Default::default() }, tty: 1, group: 10, foreground: 10, parent, uid: 501 }
}

#[test]
fn only_a_job_reading_for_tmux_or_a_transport_is_admitted() {
    let shell = |pid| member(pid, 1, "/bin/zsh");
    let admitted = [
        vec![member(11, 10, "/opt/tools/bin/tmux")],
        vec![member(11, 10, "/usr/bin/ssh")],
        vec![member(11, 10, "/usr/local/bin/mosh-client")],
        vec![member(11, 10, "/Applications/Dispatch.app/Contents/Helpers/dispatch-helper")],
        // A pane's own non-interactive `sh -c` waiting on its client, and a wrapper (strace, time) around one.
        vec![shell(10), member(11, 10, "/usr/bin/tmux")],
        vec![member(11, 10, "/usr/bin/strace"), member(12, 11, "/usr/bin/tmux")],
        // The helper's viewer and the ssh it runs.
        vec![member(11, 10, "/x/dispatch-helper"), member(12, 11, "/usr/bin/ssh")],
    ];
    for job in admitted { assert!(reads_for_tmux(&job), "{job:?}"); }
    let refused = [
        // The shell itself at its prompt: what it reads it runs.
        vec![shell(10)],
        vec![member(11, 10, "/bin/cat")],
        vec![],
        // A pipeline's other side, a job beside the client, a name that only contains tmux's.
        vec![member(11, 10, "/bin/cat"), member(12, 10, "/usr/bin/ssh")],
        vec![shell(10), member(11, 10, "/usr/bin/tmux"), member(12, 10, "/bin/cat")],
        vec![member(11, 10, "/usr/bin/tmux-wrapper")],
        vec![member(11, 10, "/usr/bin/tmuxinator")],
    ];
    for job in refused { assert!(!reads_for_tmux(&job), "{job:?}"); }
}

/// A terminal whose foreground is its shell, or a plain program printing a control stream, is never a control client:
/// `control` refuses it, so no control command is ever written to that terminal. A program that is a tmux client
/// (here by its executable's name, run by a non-interactive `sh -c`) is one.
#[test]
fn a_terminals_shell_or_plain_program_is_not_a_control_client() {
    if isolation::isolated() { return; }
    use std::os::fd::AsRawFd;
    use std::time::{Duration, Instant};
    let root = isolation::sockets().join(format!("observed-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    struct Cleanup(std::path::PathBuf, Vec<std::process::Child>);
    impl Drop for Cleanup { fn drop(&mut self) { for child in &mut self.1 { let _ = child.kill(); let _ = child.wait(); } let _ = std::fs::remove_dir_all(&self.0); } }
    let mut cleanup = Cleanup(root.clone(), Vec::new());
    // A tmux client by name only: a copy of this test binary called tmux, sleeping (`a_stand_in_sleeps`).
    let fake = root.join("tmux");
    std::fs::copy(std::env::current_exe().unwrap(), &fake).unwrap();
    let cases = [
        (vec!["/bin/sh".to_string(), "-i".into()], false),
        (vec!["/bin/sh".into(), "-c".into(), "exec cat".into()], false),
        (vec!["/bin/sh".into(), "-c".into(), format!("'{}' --exact process::observed::tests::a_stand_in_sleeps --ignored >/dev/null; :", fake.display())], true),
    ];
    for (command, expected) in cases {
        let (master, path) = interop::sys::pty().unwrap();
        let side = || std::fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
        let mut spawn = std::process::Command::new(&command[0]);
        spawn.args(&command[1..]).env("PS1", "$ ").env("ENV", "/dev/null").stdin(side()).stdout(side()).stderr(side());
        let child = interop::sys::controlled(&mut spawn).spawn().unwrap();
        let pid = child.id();
        cleanup.1.push(child);
        let observed = Observed::new(crate::tape::Tape::default(), "test/observed".into());
        let fd = crate::io::Descriptor::Live(master.as_raw_fd());
        // The job settles (exec, the child started); then the verdict holds.
        let deadline = Instant::now() + Duration::from_secs(5);
        let verdict = loop {
            let verdict = observed.control(pid, &fd);
            let settled = crate::process::foreground(master.as_raw_fd()).is_ok_and(|members| !members.is_empty() && members.iter().all(|p| {
                !p.name.starts_with("dispatch_helper") && (!expected || members.len() == 2)
            }));
            let decided = match &verdict { Ok(_) => expected, Err(error) => !expected && error.kind() == io::ErrorKind::PermissionDenied };
            if settled && decided || Instant::now() >= deadline { break verdict }
            std::thread::sleep(Duration::from_millis(20));
        };
        match (verdict, expected) {
            (Ok(_), true) => {}
            (Err(error), false) => assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{command:?}"),
            (verdict, _) => panic!("{command:?}: {verdict:?}"),
        }
        drop(master);
    }
}

/// The stand-in tmux client of the test above.
#[test]
#[ignore]
fn a_stand_in_sleeps() { std::thread::sleep(std::time::Duration::from_secs(30)); }
