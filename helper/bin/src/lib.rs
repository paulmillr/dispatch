//! Dispatch's one helper, executing the current protocol.
/// A diagnostic line on stderr. Unlike eprintln!, a stderr that is gone (its SSH session ended, its reader closed) is
/// no panic: a helper ending after its link loses the line, not its cleanup or its capture's end.
macro_rules! note { ($($arg:tt)*) => { $crate::note(&mut std::io::stderr(), format_args!($($arg)*)) }; }
pub(crate) fn note(out: &mut impl std::io::Write, line: std::fmt::Arguments) { let _ = out.write_fmt(format_args!("{line}\n")); }
#[cfg(test)]
#[path = "lib.test.rs"]
mod tests;
#[cfg(feature = "local")]
pub mod assemble;
pub mod bootstrap;
#[cfg(feature = "local")]
pub mod chat;
#[cfg(feature = "local")]
pub mod cli;
#[cfg(all(feature = "local", target_os = "macos"))]
mod isolate;
#[cfg(feature = "local")]
#[path = "parts/git/gpg.rs"]
mod gpg;
#[cfg(feature = "local")]
mod uninstall;
pub mod config;
#[cfg(test)]
#[path = "config.test.rs"]
mod config_contract;
pub mod host;
#[cfg(feature = "local")]
pub(crate) mod native;
#[cfg(feature = "local")]
pub(crate) mod process;

/// The HOME this helper keeps its own things under (`process::home_variable`: a test's helper's is its test home);
/// without local processes, the environment's.
pub(crate) fn home_variable() -> Option<std::ffi::OsString> {
    #[cfg(feature = "local")]
    { process::home_variable() }
    #[cfg(not(feature = "local"))]
    { std::env::var_os("HOME") }
}
pub mod parts;
mod plain;
pub mod relay;
pub mod surface;
#[cfg(feature = "capture")]
pub mod record;
pub mod tape;
pub mod udp;
#[cfg(feature = "local")]
pub mod view;

pub mod ssh;
#[cfg(feature = "local")]
pub mod startup;

#[cfg(all(test, feature = "local"))]
#[path = "ssh.test.rs"]
mod ssh_contract;

pub mod io;
pub mod timing;
#[cfg(feature = "local")]
pub(crate) mod pacing;

#[cfg(test)]
#[path = "timing.test.rs"]
mod timing_tests;

pub mod value;
#[cfg(feature = "local")]
pub(crate) mod reactor;

#[cfg(feature = "local")]
pub mod stats;
#[cfg(feature = "local")]
pub(crate) mod drain;

#[cfg(feature = "local")]
pub(crate) mod watch;

#[cfg(feature = "local")]
pub(crate) mod collect;

#[cfg(feature = "local")]
pub(crate) mod hooks;

#[cfg(feature = "local")]
pub(crate) mod launch;

#[cfg(feature = "local")]
pub(crate) mod executable;

#[cfg(feature = "local")]
pub(crate) mod channel;

#[cfg(all(test, feature = "capture"))]
mod test_capture {
    include!("../../captures/tests/support.rs");
}
