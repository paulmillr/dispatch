//! Generates the messages from `versions/<N>.json` with helper/protocol/codegen (the Rust only: lib.rs includes it; Swift has
//! none of them), which refuses a version that changes what an older one defined. The parts' definitions
//! (`api/<N>.json`, one file per version) the same way, apart: `api.rs` (the `api` module) and the Swift package's
//! `Api.swift` (committed: Xcode never runs cargo), rewritten when the definitions change it (a test checks the committed
//! copy); and the made-up example
//! part the tests round-trip (`fixtures/example`: `example.rs`, and the Swift tests' `Example.swift`).

// A forwarded prefix binding must have a single control reply. The Mac's
// prefix table and mux.command use the same commands, tokens and exclusions.
// Split on ASCII space in both languages, including before combining marks.
fn tmux_policy() -> (String, String) {
    let commands = [
        "select-pane", "selectp", "last-pane", "lastp", "select-window", "selectw", "last-window", "last",
        "select-layout", "selectl", "next-layout", "nextl", "previous-layout", "prevl", "resize-pane", "resizep",
        "swap-pane", "swapp", "rotate-window", "rotatew", "swap-window", "swapw", "send-prefix",
    ];
    let blocks = ["{", "}"];
    let forbidden = "`;|&<>()!$";
    let rust = format!(r#"
pub fn tmux_forwardable(text: &str) -> bool {{
    let mut words = text.split(' ');
    words.next().is_some_and(|name| {commands:?}.contains(&name))
        && !words.any(|word| {blocks:?}.contains(&word))
        && !text.chars().any(|c| c.is_control() || {forbidden:?}.contains(c))
}}
"#);
    let swift = format!(r#"
extension Api {{
    private static let tmuxCommands: Set<String> = {commands:?}
    public static func tmuxForwardable(_ text: String) -> Bool {{
        var words = text.unicodeScalars.split(separator: " ", omittingEmptySubsequences: false).makeIterator()
        guard let name = words.next(), tmuxCommands.contains(String(name)) else {{ return false }}
        while let word = words.next() {{
            if {blocks:?}.contains(String(word)) {{ return false }}
        }}
        return !text.unicodeScalars.contains {{ $0.properties.generalCategory == .control || {forbidden:?}.unicodeScalars.contains($0) }}
    }}
}}
"#);
    (rust, swift)
}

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
    // Split legacy method/value/surface definitions into a test-only include so normal builds only compile
    // the live frames, their reachable types, capture Mosh types, error codes, and schema.
    let (live, legacy) = codegen::rust::generate_split(newest);
    std::fs::write(out.join("messages.rs"), live + &codegen::schema::types(newest, "SCHEMA")).unwrap();
    std::fs::write(out.join("messages_legacy.rs"), legacy + &codegen::surface::rust(newest)).unwrap();
    println!("cargo::rerun-if-changed=fixtures/example");
    let api = |dir: &str| codegen::api::versions(&manifest.join(dir)).unwrap_or_else(|e| panic!("{dir}: {e}")).pop().unwrap();
    let (parts, example) = (api("api"), api("fixtures/example"));
    let (tmux, swift_tmux) = tmux_policy();
    std::fs::write(out.join("api.rs"), codegen::api::rust(&parts) + &codegen::schema::api(&parts, "SCHEMA") + &tmux).unwrap();
    std::fs::write(out.join("example.rs"), codegen::api::rust(&example)).unwrap();
    println!("cargo::rerun-if-changed=fixtures/objects");
    std::fs::write(out.join("objects.rs"), codegen::api::rust(&api("fixtures/objects"))).unwrap();
    println!("cargo::rerun-if-changed=fixtures/clocks");
    std::fs::write(out.join("clocks.rs"), codegen::api::rust(&api("fixtures/clocks"))).unwrap();
    // The Swift package's files, written back when the definitions change them (skipped in a copy of this crate alone),
    // and kept in OUT_DIR for the test that checks the committed ones are what the definitions generate. Not a rerun
    // input: they are this script's output, and a touch of them would rebuild every crate that depends on this one.
    let swift = manifest.join("../swift");
    let wire_out = out.join("dispatch_wire");
    std::fs::create_dir_all(&wire_out).unwrap();
    let mut api_files = codegen::api::swift_files(&parts, "Api");
    if let Some((_, text)) = api_files.iter_mut().find(|(name, _)| name == "Api.swift") {
        text.push_str(&swift_tmux);
    }
    let mut manifest_names = Vec::new();
    for (file, text) in &api_files {
        manifest_names.push(file.as_str());
        std::fs::write(wire_out.join(file), text).unwrap();
        let path = swift.join("Sources/DispatchWire").join(file);
        if path.parent().unwrap().is_dir() && codegen::write(&path, text).unwrap() {
            println!("cargo::warning={} rewritten from the definitions: commit it with them", path.display());
        }
    }
    std::fs::write(out.join("dispatch_wire_manifest.txt"), manifest_names.join("\n")).unwrap();
    let example_text = "import DispatchWire\n\n".to_string() + &codegen::api::swift(&example, "ExampleParts");
    std::fs::write(out.join("Example.swift"), &example_text).unwrap();
    let example_path = swift.join("Tests/DispatchWireTests/Example.swift");
    if example_path.parent().unwrap().is_dir() && codegen::write(&example_path, &example_text).unwrap() {
        println!("cargo::warning={} rewritten from the definitions: commit it with them", example_path.display());
    }
}
