//! Native Codex integration; external JSON ends at these typed projections.
pub mod native;
pub(crate) mod side;
pub mod install;
pub mod rpc;
pub mod endpoint;
pub mod websocket;
pub mod connection;
mod backend;
mod discovery;
pub(crate) mod records;
pub(crate) mod limits;
pub(crate) mod tools;
pub use backend::Codex;
/// Attention for an approval the main TUI asks itself: Chat cannot answer it.
pub(crate) const APPROVAL:&str="Codex needs approval in Terminal.";
