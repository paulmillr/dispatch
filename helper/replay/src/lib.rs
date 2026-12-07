//! Replay helpers on a virtual network, using their actual clocks and I/O records.
pub mod net;
#[cfg(feature = "harness")]
pub mod ipc;
#[cfg(feature = "harness")]
pub mod engine;
#[cfg(feature = "records")]
pub mod profile;
#[cfg(feature = "harness")]
pub mod source;
#[cfg(feature = "harness")]
pub mod scenario;
#[cfg(feature = "harness")]
pub mod oracle;
#[cfg(feature = "records")]
pub mod records;
pub mod peer;
#[cfg(feature = "harness")]
pub mod case;

#[cfg(test)]
#[path = "net.test.rs"]
mod tests;

#[cfg(all(test, feature = "local"))]
#[path = "source.test.rs"]
mod source_tests;

#[cfg(all(test, feature = "local"))]
#[path = "provider.test.rs"]
mod provider_tests;

#[cfg(feature = "harness")]
pub mod carrier;

#[cfg(test)]
mod test_capture {
    include!("../../captures/tests/support.rs");
}
