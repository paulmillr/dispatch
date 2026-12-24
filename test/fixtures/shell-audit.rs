// Compile directly with rustc: use the production startup generator unchanged.
#[path = "../../helper/bin/src/startup/shell.rs"]
mod startup;

// What startup reads from the rest of the helper, as there (hooks.rs and assemble.rs need its protocol crate).
mod hooks {
    pub const ENDPOINT: &str = "DISPATCH_HELPER_ENDPOINT";
    pub const CAPABILITY: &str = "DISPATCH_HELPER_CAPABILITY";
}
mod assemble {
    pub const TYPED: [(&str, &str); 5] = [("agy", "agy"), ("claude", "claude"), ("codex", "codex"), ("pi", "pi"), ("herdr", "herdr")];
}

fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    let integration = startup::Integration::typed(&[("codex".into(), "codex".into())]);
    let env = |name: &str| std::env::var_os(name);
    let resources = startup::resources(&env, args[4].as_ref());
    let (mut command, files) = startup::prepare(
        args[1].as_ref(), args[2].as_ref(), args[3].as_ref(),
        args[4].as_ref(), None, Some(&integration), resources.as_deref(), &env, &|path| path.is_dir(),
    );
    std::fs::create_dir_all(&args[3]).unwrap();
    for (name, bytes) in files {
        let path = std::path::Path::new(&args[3]).join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    // Interactive startup without needing to borrow the user's terminal.
    // Bash's generated command already contains -i; its stdin carries the probe.
    if std::path::Path::new(&args[1]).file_name().unwrap() != "bash" {
        command.arg("-i");
    }
    std::process::exit(command.status().unwrap().code().unwrap_or(1));
}
