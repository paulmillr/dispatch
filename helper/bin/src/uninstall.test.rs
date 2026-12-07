//! Removal uses only an isolated account fixture, including its configured agent directories.
use codegen::json::Json;
use std::{collections::BTreeMap, os::unix::fs::DirBuilderExt, path::{Path, PathBuf}, process::{Command, Output}};

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("dispatch-uninstall-{}-{name}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }

    fn write(&self, name: &str, bytes: &[u8]) {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_dispatch-helper")).arg("uninstall").args(args)
            .env("HOME", &self.0).env("DISPATCH_TEST_ROOT", &self.0)
            .env("CLAUDE_CONFIG_DIR", self.0.join(".claude")).env("CODEX_HOME", self.0.join(".codex"))
            .env("PI_CODING_AGENT_DIR", self.0.join(".pi/agent")).output().unwrap()
    }

    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn read(root: &Path, path: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in std::fs::read_dir(path).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() { read(root, &path, out); }
                else { out.insert(path.strip_prefix(root).unwrap().into(), std::fs::read(path).unwrap()); }
            }
        }
        let mut files = BTreeMap::new();
        read(&self.0, &self.0, &mut files);
        files
    }
}

impl Drop for Home {
    fn drop(&mut self) { std::fs::remove_dir_all(&self.0).unwrap(); }
}

#[test]
fn uninstall_dry_run_preserves_every_file_and_real_removal_keeps_other_settings() {
    if isolation::isolated() { return; }
    let home = Home::new("hooks");
    let before = br#"{"theme":"dark","hooks":{"Start":[{"matcher":"*","hooks":[{"type":"command","command":"'/old path/dispatch-helper-previous' hook claude"},{"type":"command","command":"keep-me"}]}],"End":[{"hooks":[{"type":"command","command":"dispatch-helper hook codex"}]}]}}"#;
    home.write(".claude/settings.json", before);
    home.write(".codex/hooks.json", before);
    home.write(".claude/.dispatch-hooks.lock", b"");
    home.write(".codex/.dispatch-hooks.lock", b"");
    home.write(".dispatch/bin/dispatch-helper", b"fixture helper");
    home.write("unrelated", b"keep");
    let files = home.files();
    let dry = home.run(&["--dry-run"]);
    assert_eq!((dry.status.code(), dry.stderr), (Some(0), Vec::new()));
    assert_eq!(home.files(), files);
    let expected = format!("{0}/.claude/settings.json: would remove 2 Dispatch hooks\n{0}/.codex/hooks.json: would remove 2 Dispatch hooks\n{0}/.claude/.dispatch-hooks.lock: would remove\n{0}/.codex/.dispatch-hooks.lock: would remove\n{0}/.dispatch: would remove\n", home.0.display());
    assert_eq!(dry.stdout, expected.as_bytes());
    let result = home.run(&[]);
    assert_eq!((result.status.code(), result.stderr), (Some(0), Vec::new()));
    assert_eq!(result.stdout, expected.replace("would remove", "removed").as_bytes());
    let mut files = home.files();
    let after = br#"{"theme":"dark","hooks":{"Start":[{"matcher":"*","hooks":[{"type":"command","command":"keep-me"}]}]}}"#;
    // The same keys with the same values, in any order: each writer keeps its own key order.
    fn sorted(value: Json) -> Json {
        match value {
            Json::Object(mut fields) => { fields.sort_by(|a, b| a.0.cmp(&b.0)); Json::Object(fields.into_iter().map(|(k, v)| (k, sorted(v))).collect()) }
            Json::List(items) => Json::List(items.into_iter().map(sorted).collect()),
            value => value,
        }
    }
    let json = |bytes: &[u8]| sorted(Json::parse(std::str::from_utf8(bytes).unwrap()).unwrap());
    for name in [".claude/settings.json", ".codex/hooks.json"] {
        let bytes = files.remove(Path::new(name)).unwrap();
        assert_eq!(json(&bytes), json(after), "{name}");
    }
    assert_eq!(files, BTreeMap::from([(PathBuf::from("unrelated"), b"keep".to_vec())]));
}

#[test]
fn uninstall_refuses_a_live_helper_and_preserves_invalid_settings() {
    if isolation::isolated() { return; }
    use std::os::fd::AsRawFd;
    unsafe extern "C" { fn flock(fd: i32, operation: i32) -> i32; }
    let home = Home::new("live");
    home.write(".dispatch/run/helper/lock", b"");
    home.write(".claude/settings.json", b"invalid");
    let file = std::fs::File::open(home.0.join(".dispatch/run/helper/lock")).unwrap();
    assert_eq!(unsafe { flock(file.as_raw_fd(), 2 | 4) }, 0);
    let before = home.files();
    let refused = home.run(&[]);
    assert_eq!((refused.status.code(), refused.stdout, refused.stderr), (Some(3), Vec::new(), b"A Dispatch helper is still running here. Quit Dispatch, or close its SSH sessions to this host, then run this again.\n".to_vec()));
    assert_eq!(home.files(), before);
    drop(file);
    let invalid = home.run(&[]);
    let error = format!("{}/.claude/settings.json: not valid hook settings JSON; nothing was changed\nKept ~/.dispatch: fix the hook settings above, then run this again.\n", home.0.display());
    assert_eq!((invalid.status.code(), invalid.stdout, invalid.stderr), (Some(1), Vec::new(), error.into_bytes()));
    assert_eq!(home.files(), before);
}

#[test]
fn uninstall_keeps_a_modified_pi_extension_and_its_records() {
    if isolation::isolated() { return; }
    let home = Home::new("pi");
    home.write(".pi/agent/extensions/dispatch-chat.js", b"// user-modified extension");
    home.write(".pi/agent/dispatch/record", b"record");
    let before = home.files();
    let result = home.run(&[]);
    let error = format!("{0}/.pi/agent: {0}/.pi/agent/extensions/dispatch-chat.js was modified; it was kept\n", home.0.display());
    assert_eq!((result.status.code(), result.stdout, result.stderr), (Some(1), Vec::new(), error.into_bytes()));
    assert_eq!(home.files(), before);
}

#[test]
fn uninstall_removes_the_bundled_pi_extension_and_its_records() {
    if isolation::isolated() { return; }
    let home = Home::new("pi-owned");
    home.write(".pi/agent/extensions/dispatch-chat.js", include_bytes!("parts/chat/pi.js"));
    home.write(".pi/agent/dispatch/record", b"record");
    let result = home.run(&[]);
    assert_eq!((result.status.code(), result.stderr), (Some(0), Vec::new()));
    let output = format!("{0}/.pi/agent/extensions/dispatch-chat.js: removed\n{0}/.pi/agent/dispatch: removed\n", home.0.display());
    assert_eq!(result.stdout, output.as_bytes());
    assert_eq!(home.files(), BTreeMap::new());
}
