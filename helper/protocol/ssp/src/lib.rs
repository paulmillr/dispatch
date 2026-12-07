//! mosh's wire protocol for both roles, without I/O (README.md). Layers, bottom up: AES-128 on the CPU's instructions
//! and OCB; zlib and a minimal protobuf codec; the generic datagram transport (encryption, sequence numbers,
//! timestamps, round-trip time, fragments); the generic state synchronization; and mosh's own messages, state types
//! and constants on top.

pub mod aes;
pub mod codec;
pub mod mosh;
pub mod datagram;
pub mod fragment;
pub mod ocb;
pub mod proto;
pub mod roam;
pub mod sync;
pub mod transport;

pub mod zlib;
pub mod mtu;

#[cfg(test)]
#[path = "mtu.test.rs"]
mod mtu_tests;

#[cfg(test)]
mod fixture;
