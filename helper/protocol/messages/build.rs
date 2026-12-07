//! Generates the messages from `versions/<N>.json` with helper/protocol/codegen (the Rust only: lib.rs includes it; Swift has
//! none of them), which refuses a version that changes what an older one defined. The parts' definitions
//! (`api/<N>.json`, one file per version) the same way, apart: `api.rs` (the `api` module) and the Swift package's
//! `Api.swift` (committed: Xcode never runs cargo), rewritten when the definitions change it (a test checks the committed
//! copy); and the made-up example
//! part the tests round-trip (`fixtures/example`: `example.rs`, and the Swift tests' `Example.swift`).

fn main() {
    let manifest = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    println!("cargo::rerun-if-changed=versions");
    println!("cargo::rerun-if-changed=api");
    let versions = codegen::model::versions(&manifest.join("versions")).unwrap_or_else(|e| panic!("versions/*.json: {e}"));
    let newest = versions.last().unwrap();
    codegen::model::bounded(newest).expect("every shipped string/bytes declaration has a byte bound and reason");
    newest.staging().expect("upload metadata has a finite encoded maximum");
    // The definitions as data (`schema`) beside each set's code: what the replay check compares by.
    std::fs::write(out.join("messages.rs"), codegen::rust::generate(newest) + &codegen::surface::rust(newest) + &codegen::schema::types(newest, "SCHEMA")).unwrap();
    std::fs::write(out.join("sha256.rs"), codegen::SHA256).unwrap();
    println!("cargo::rerun-if-changed=fixtures/example");
    let api = |dir: &str| codegen::api::versions(&manifest.join(dir)).unwrap_or_else(|e| panic!("{dir}: {e}")).pop().unwrap();
    let (parts, example) = (api("api"), api("fixtures/example"));
    std::fs::write(out.join("api.rs"), codegen::api::rust(&parts) + &codegen::schema::api(&parts, "SCHEMA")).unwrap();
    std::fs::write(out.join("example.rs"), codegen::api::rust(&example)).unwrap();
    println!("cargo::rerun-if-changed=fixtures/objects");
    std::fs::write(out.join("objects.rs"), codegen::api::rust(&api("fixtures/objects"))).unwrap();
    println!("cargo::rerun-if-changed=fixtures/clocks");
    std::fs::write(out.join("clocks.rs"), codegen::api::rust(&api("fixtures/clocks"))).unwrap();
    // The Swift package's files, written back when the definitions change them (skipped in a copy of this crate alone),
    // and kept in OUT_DIR for the test that checks the committed ones are what the definitions generate. Not a rerun
    // input: they are this script's output, and a touch of them would rebuild every crate that depends on this one.
    let swift = manifest.join("../swift");
    for (name, text) in [
        ("Sources/DispatchWire/Api.swift", codegen::api::swift(&parts, "Api")),
        ("Tests/DispatchWireTests/Example.swift", "import DispatchWire\n\n".to_string() + &codegen::api::swift(&example, "ExampleParts")),
    ] {
        std::fs::write(out.join(std::path::Path::new(name).file_name().unwrap()), &text).unwrap();
        let path = swift.join(name);
        if path.parent().unwrap().is_dir() && codegen::write(&path, &text).unwrap() {
            println!("cargo::warning={} rewritten from the definitions: commit it with them", path.display());
        }
    }
}
