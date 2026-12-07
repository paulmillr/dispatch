//! The protocol's generator: one model of the per-version definitions (`model`, with the append-only rule) and its
//! outputs, Rust (`rust`) and Swift (`swift`), which read and write the same bytes, and the app's
//! `Command`/`Notify` over them (`surface`); `api`: the parts' definitions (one JSON file per version)
//! and their own `Command`/`Notify`; `schema`: a definition set as data (`messages::schema`). Build scripts call it (`helper/protocol/messages/build.rs`); it has no dependencies.
//! `prototype`: sync's earlier definitions, until it moves.

pub mod api;
mod calls;
mod objects;
pub mod json;
pub mod model;
pub mod rust;
pub mod schema;
pub mod surface;
pub mod swift;
pub mod prototype;
// The generator and generated runtime share the portable hash implementation.
#[allow(unsafe_code, dead_code)]
mod sha256;
pub use sha256::hash;

/// Shared SHA-256 runtime source, emitted beside the generated messages (no runtime/build dependency cycle).
pub const SHA256: &str = include_str!("sha256.rs");

/// Writes `text` to `path` when what is there differs (a temporary file renamed over it, so builds running at once
/// never leave half a file); true when it wrote. For generated files that are committed (Xcode never runs cargo).
pub fn write(path: &std::path::Path, text: &str) -> std::io::Result<bool> {
    if std::fs::read_to_string(path).is_ok_and(|old| old == text) {
        return Ok(false);
    }
    let temporary = path.with_extension(format!("{}.part", std::process::id()));
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, path)?;
    Ok(true)
}
