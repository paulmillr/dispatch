use crate::config::{Context, Environment, Error, Harness, resolve};
use std::{fs, os::unix::{ffi::OsStringExt, fs::DirBuilderExt}, path::PathBuf};

struct Root(PathBuf);
impl Root {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("dispatch-config-{}-{name}", std::process::id()));
        assert!(!path.exists(), "private fixture already exists");
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        let root = Self(path);
        for name in ["helper", "agent", "account", "cwd", "other"] {
            fs::DirBuilder::new().mode(0o700).create(root.0.join(name)).unwrap();
        }
        root
    }
    fn path(&self, name: &str) -> PathBuf { self.0.join(name) }
}
impl Drop for Root {
    fn drop(&mut self) { fs::remove_dir_all(&self.0).unwrap(); }
}

#[test]
fn config_roots_follow_each_harness_environment_and_fallback_rules() {
    use Harness::*;
    let root = Root::new("rules");
    let helper = root.path("helper");
    let agent = root.path("agent");
    let account = root.path("account");
    let cwd = root.path("cwd");
    let other = root.path("other");
    let empty = Environment::new();
    let own = Environment::from([
        ("HOME".into(), helper.clone()),
        ("CLAUDE_CONFIG_DIR".into(), helper.join("claude")),
        ("CODEX_HOME".into(), helper.join("codex")),
        ("PI_CODING_AGENT_DIR".into(), helper.join("pi")),
    ]);
    let theirs = Environment::from([("HOME".into(), agent.clone())]);
    let configured = Environment::from([
        ("HOME".into(), agent.clone()),
        ("CLAUDE_CONFIG_DIR".into(), other.join("claude")),
        ("CODEX_HOME".into(), other.join("codex")),
        ("PI_CODING_AGENT_DIR".into(), other.join("pi")),
    ]);
    let blank = Environment::from([
        ("HOME".into(), agent.clone()),
        ("CLAUDE_CONFIG_DIR".into(), PathBuf::new()),
        ("CODEX_HOME".into(), PathBuf::new()),
        ("PI_CODING_AGENT_DIR".into(), PathBuf::new()),
    ]);
    let rows = [
        (Claude, &own, None, Some(account.as_path()), Ok(Some(helper.join("claude")))),
        (Codex, &own, None, Some(account.as_path()), Ok(Some(helper.join("codex")))),
        (Pi, &own, None, Some(account.as_path()), Ok(Some(helper.join("pi")))),
        (Claude, &own, Some(&theirs), Some(account.as_path()), Ok(Some(agent.join(".claude")))),
        (Codex, &own, Some(&theirs), Some(account.as_path()), Ok(Some(helper.join(".codex")))),
        (Pi, &own, Some(&theirs), Some(account.as_path()), Ok(Some(agent.join(".pi/agent")))),
        (Claude, &own, Some(&configured), Some(account.as_path()), Ok(Some(other.join("claude")))),
        (Codex, &own, Some(&configured), Some(account.as_path()), Ok(Some(other.join("codex")))),
        (Pi, &own, Some(&configured), Some(account.as_path()), Ok(Some(other.join("pi")))),
        (Claude, &own, Some(&blank), Some(account.as_path()), Err(Error::Relative)),
        (Codex, &own, Some(&blank), Some(account.as_path()), Ok(Some(helper.join(".codex")))),
        (Pi, &own, Some(&blank), Some(account.as_path()), Ok(Some(agent.join(".pi/agent")))),
        (Claude, &empty, Some(&empty), Some(account.as_path()), Ok(Some(account.join(".claude")))),
        (Codex, &empty, Some(&empty), Some(account.as_path()), Err(Error::Missing)),
        (Pi, &empty, Some(&empty), Some(account.as_path()), Ok(Some(account.join(".pi/agent")))),
        (Claude, &empty, None, None, Err(Error::Missing)),
        (Codex, &empty, None, None, Err(Error::Missing)),
        (Pi, &empty, None, None, Err(Error::Missing)),
        (Nanocodex, &empty, None, None, Ok(None)),
        (Nanocodex, &own, Some(&configured), Some(account.as_path()), Ok(None)),
    ];
    for (harness, own, agent, home, expected) in rows {
        assert_eq!(resolve(harness, Context { own, agent, home, directory: &cwd }), expected, "{harness:?}");
    }
}

#[test]
fn config_relative_and_tilde_paths_keep_the_existing_filesystem_context() {
    let root = Root::new("paths");
    let home = root.path("helper");
    let cwd = root.path("cwd");
    for (harness, name, value, expected) in [
        (Harness::Claude, "CLAUDE_CONFIG_DIR", "relative", Err(Error::Relative)),
        (Harness::Claude, "CLAUDE_CONFIG_DIR", "~/config", Err(Error::Relative)),
        (Harness::Codex, "CODEX_HOME", "relative", Ok(Some(cwd.join("relative")))),
        (Harness::Codex, "CODEX_HOME", "~/config", Ok(Some(cwd.join("~/config")))),
        (Harness::Pi, "PI_CODING_AGENT_DIR", "relative", Err(Error::Relative)),
        (Harness::Pi, "PI_CODING_AGENT_DIR", "~", Ok(Some(home.clone()))),
        (Harness::Pi, "PI_CODING_AGENT_DIR", "~/config", Ok(Some(home.join("config")))),
    ] {
        let own = Environment::from([("HOME".into(), home.clone()), (name.into(), value.into())]);
        assert_eq!(resolve(harness, Context { own: &own, agent: None, home: None, directory: &cwd }), expected);
    }
    let selected = root.path("missing/link/../config");
    for (harness, name) in [(Harness::Claude, "CLAUDE_CONFIG_DIR"), (Harness::Codex, "CODEX_HOME"), (Harness::Pi, "PI_CODING_AGENT_DIR")] {
        let own = Environment::from([("HOME".into(), home.clone()), (name.into(), selected.clone())]);
        assert_eq!(resolve(harness, Context { own: &own, agent: None, home: None, directory: &cwd }), Ok(Some(selected.clone())));
    }
}

#[test]
fn config_paths_preserve_native_bytes_and_pi_refuses_unrepresentable_values() {
    let root = Root::new("bytes");
    let home = root.path("helper");
    let selected = home.join(std::ffi::OsString::from_vec(vec![0xff]));
    for (harness, name, expected) in [
        (Harness::Claude, "CLAUDE_CONFIG_DIR", Ok(Some(selected.clone()))),
        (Harness::Codex, "CODEX_HOME", Ok(Some(selected.clone()))),
        (Harness::Pi, "PI_CODING_AGENT_DIR", Err(Error::Encoding)),
    ] {
        let own = Environment::from([("HOME".into(), home.clone()), (name.into(), selected.clone())]);
        assert_eq!(resolve(harness, Context { own: &own, agent: None, home: None, directory: &home }), expected);
    }
    for own in [
        Environment::from([("HOME".into(), selected), ("PI_CODING_AGENT_DIR".into(), home.clone())]),
        Environment::from([("HOME".into(), home.clone()), ("PI_CODING_AGENT_DIR".into(), format!("/{}", "x".repeat(4095)).into())]),
        Environment::from([("HOME".into(), home.clone()), ("PI_CODING_AGENT_DIR".into(), "/bad\0path".into())]),
    ] {
        let expected = if own["HOME"].to_str().is_none() { Error::Encoding } else { Error::Invalid };
        assert_eq!(resolve(Harness::Pi, Context { own: &own, agent: None, home: None, directory: &home }), Err(expected));
    }
}

#[test]
fn config_empty_homes_and_independent_captures_do_not_use_ambient_fallbacks() {
    let root = Root::new("isolation");
    let cwd = root.path("cwd");
    let own = Environment::from([("HOME".into(), PathBuf::new())]);
    for (harness, expected) in [
        (Harness::Claude, Err(Error::Relative)),
        (Harness::Codex, Err(Error::Missing)),
        (Harness::Pi, Ok(Some("/.pi/agent".into()))),
    ] {
        assert_eq!(resolve(harness, Context { own: &own, agent: None, home: Some(&root.0), directory: &cwd }), expected);
    }
    for path in [root.path("helper"), root.path("other")] {
        let own = Environment::from([("HOME".into(), path.clone())]);
        for (harness, suffix) in [(Harness::Claude, ".claude"), (Harness::Codex, ".codex"), (Harness::Pi, ".pi/agent")] {
            assert_eq!(resolve(harness, Context { own: &own, agent: None, home: None, directory: &cwd }), Ok(Some(path.join(suffix))));
        }
    }
}

#[test]
fn config_invalid_paths_are_errors_and_never_an_absent_root() {
    let root = Root::new("invalid");
    let empty = Environment::new();
    for (harness, name) in [(Harness::Claude, "CLAUDE_CONFIG_DIR"), (Harness::Codex, "CODEX_HOME")] {
        let own = Environment::from([(name.into(), root.0.join("bad\0path"))]);
        assert_eq!(resolve(harness, Context { own: &own, agent: None, home: None, directory: &root.0 }), Err(Error::Invalid));
    }
    let own = Environment::from([("CODEX_HOME".into(), "relative".into())]);
    assert_eq!(resolve(Harness::Codex, Context { own: &own, agent: None, home: None, directory: std::path::Path::new("relative-cwd") }), Err(Error::Relative));
    assert_eq!(resolve(Harness::Claude, Context { own: &empty, agent: None, home: Some(std::path::Path::new("relative-home")), directory: &root.0 }), Err(Error::Relative));
    let home = root.0.join(std::ffi::OsString::from_vec(vec![0xff]));
    assert_eq!(resolve(Harness::Pi, Context { own: &empty, agent: None, home: Some(&home), directory: &root.0 }), Err(Error::Encoding));
}
