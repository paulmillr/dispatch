//! Reader dispatch comes from the same definitions as the generated types, including each command's result.

fn main() {
    let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let definitions = root.join("../protocol/messages");
    println!("cargo::rerun-if-changed={}", definitions.display());
    let mut dirs = vec![definitions.join("api"), definitions.join("versions")];
    let mut files = Vec::new();
    for at in 0.. {
        if at == dirs.len() { break }
        for entry in std::fs::read_dir(&dirs[at]).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() { dirs.push(path); }
            else if path.extension().is_some_and(|e| e == "json") { files.push(path); }
        }
    }
    files.sort();
    let mut bytes = Vec::new();
    for file in files {
        bytes.extend_from_slice(file.strip_prefix(&definitions).unwrap().to_str().unwrap().as_bytes());
        bytes.push(0);bytes.extend(std::fs::read(file).unwrap());bytes.push(0);
    }
    let hash: String = codegen::hash(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    println!("cargo::rustc-env=DISPATCH_CAPTURE_DEFINITIONS={hash}");
    let api = codegen::api::versions(&definitions.join("api")).expect("protocol definitions").pop().expect("a protocol version");
    let mut text = "fn command(id: (u16, u16)) -> Option<(&'static str, fn(&[u8], bool) -> String)> { match id {\n".to_string();
    let mut results = "fn result(id: (u16, u16)) -> Option<fn(&[u8]) -> Option<Vec<u8>>> { match id {\n".to_string();
    for entry in &api.commands {
        let descriptor = format!("api::commands::{}{}", codegen::model::camel(&entry.part.1), codegen::model::camel(&entry.name));
        text += &format!("({}, {}) => Some((<{descriptor} as api::Call>::NAME, result::<{descriptor}>)),\n", entry.part.0, entry.id);
        results += &format!("({}, {}) => Some(written::<{descriptor}>),\n", entry.part.0, entry.id);
    }
    results += "_ => None } }\n";
    text += "_ => None } }\nfn notify(id: (u16, u16)) -> Option<&'static str> { match id {\n";
    for entry in &api.notifies {
        text += &format!("({}, {}) => Some({:?}),\n", entry.part.0, entry.id, format!("{}.{}", entry.part.1, entry.name));
    }
    text += "_ => None } }\n";
    text += "fn named(name: &str, bytes: &[u8], render: bool) -> Option<String> { Some(match name {\n";
    for ty in &api.defs.types {
        let rust = codegen::model::camel(&ty.name);
        text += &format!("{:?} => decoded(api::{rust}::decode(bytes),SCHEMA.form(name),bytes,render),\n",ty.name);
    }
    text += "_ => return None }) }\n";
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("inspect.rs"), text).unwrap();
    std::fs::write(out.join("results.rs"), results).unwrap();
    // The same real types with test-only annotations exercise nested strings, byte results and lists without
    // assigning secrecy to any production part's fields here. Each part owns its own annotations. (The production
    // table is messages::api::SCHEMA.)
    let mut fixture = codegen::api::versions(&definitions.join("api")).unwrap().pop().unwrap();
    for (name, fields) in [("ssh_open_params",&["destination","server"][..]),("ssh_transport_openssh",&["command"][..]),("files_read_result",&["path"][..])] {
        let t = fixture.defs.types.iter_mut().find(|t|t.name == name).unwrap();
        let codegen::model::Body::Message(entries) = &mut t.body else { unreachable!() };
        for f in entries { if fields.contains(&f.name.as_str()) { f.secret = true; } }
    }
    let schema = format!("#[cfg(test)]\nmod fixture {{\n{}}}\n#[cfg(test)]\npub(crate) use fixture::TEST_SCHEMA;\n", codegen::schema::api(&fixture, "TEST_SCHEMA"));
    std::fs::write(out.join("mask.rs"),schema).unwrap();
}
