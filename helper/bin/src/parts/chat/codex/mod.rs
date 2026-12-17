//! Native Codex integration; external JSON ends at these typed projections.
pub mod native;
pub(crate) use chat_core::codex::side;
pub use chat_core::codex::install;
pub use chat_core::codex::rpc;
pub mod endpoint;
pub use chat_core::codex::websocket;
pub mod connection;
mod backend;
mod discovery;
pub(crate) mod records;
pub(crate) mod limits;
pub(crate) mod tools;
pub use backend::Codex;
/// Attention for an approval the main TUI asks itself: Chat cannot answer it.
pub(crate) const APPROVAL:&str="Codex needs approval in Terminal.";
