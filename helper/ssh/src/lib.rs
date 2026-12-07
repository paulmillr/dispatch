//! ssh.open's in-process transport for the helper's shared transport interface: the app's SSH engine (the iPhone's
//! Swift SSHEngine, Mobile/Transport) called through a C ABI (`client::Engine`).
#[cfg(feature = "swift")]
pub mod client;
#[cfg(feature = "swift")]
mod transport;
#[cfg(feature = "swift")]
pub use transport::{InProcess, open};
#[cfg(feature = "swift")]
pub use client::inspect;
#[cfg(feature = "swift")]
pub fn provider() -> helper::ssh::Provider {
    let keys = std::sync::Arc::new(client::Cache::default());
    helper::ssh::Provider { open: std::sync::Arc::new(move |params, ask| transport::owned(params, ask, keys.clone())), inspect }
}

/// An engine table over OpenSSH, for tests on systems without the app (Linux): src/openssh-engine.rs.
#[cfg(all(feature = "swift", any(test, feature = "openssh-engine")))]
#[path = "openssh-engine.rs"]
pub mod openssh_engine;

#[cfg(all(test, feature = "swift"))]
use helper::{io, ssh};

#[cfg(all(test, feature = "swift"))]
#[path = "lib.test.rs"]
mod tests;

/// The replay peer may recompute only pure key inspection from actual caller material. Its recorded comparison is
/// still the public schema projection; the private seed returned to the app is never restored from a capture.
#[cfg(feature = "swift")]
pub fn pure(command: &messages::api::Command) -> Option<messages::api::Outcome> {
    let messages::api::Command::Ssh(messages::api::command::Ssh::Key(params)) = command else { return None };
    Some(match inspect(params) {
        Ok(info) => messages::api::Outcome::Ok(info.encoded()),
        Err(error) => messages::api::Outcome::Error(error.to_string()),
    })
}
