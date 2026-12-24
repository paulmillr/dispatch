//! `dispatch-helper` (helper/bin's cli.rs) with the in-process ssh beside OpenSSH: ssh.open takes either.
fn main() -> std::process::ExitCode {
    helper::cli::main(dispatch_protocol_ssh::provider())
}
