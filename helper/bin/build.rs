//! Generates the message structs from `messages/<version>.json` with helper/protocol/codegen's prototype generator (the
//! earlier definitions, until sync moves onto helper/protocol/messages), which refuses a version that changes what an older
//! one defined: the Rust here (frame.rs includes it). The Swift package now speaks helper/protocol/messages (DispatchWire).

fn main() {
    let manifest = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    println!("cargo::rerun-if-changed=src/udp/frames");
    let messages = codegen::prototype::model::load(&manifest.join("src/udp/frames")).unwrap_or_else(|e| panic!("messages/*.json: {e}"));
    std::fs::write(out.join("messages.rs"), codegen::prototype::rust::generate(&messages)).unwrap();
}
