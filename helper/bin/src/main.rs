//! `dispatch-helper` (cli.rs) with OpenSSH as its ssh.
fn main() -> std::process::ExitCode {
    dispatch_helper::cli::main(Default::default())
}
