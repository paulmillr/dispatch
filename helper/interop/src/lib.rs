//! Interop with stock mosh: the recorded corpus read back (`capture`), Dispatch's terminal as the protocol's screen
//! (`screen`), what a recorded client screen shows in terms of the states the client had received (`explain`), and the
//! system calls the live drivers (src/bin: ssp-client, ssp-server) need (`sys`).

pub mod capture;
pub mod client;
pub mod explain;
pub mod record;
pub mod resolve;
pub mod screen;
pub mod sys;

#[cfg(test)]
#[path = "corpus.test.rs"]
mod corpus;

#[cfg(test)]
#[path = "pair.test.rs"]
mod pair;
