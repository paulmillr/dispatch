use super::*;

/// Upstream helper/harnesses/codex/src/lifecycle.test.rs:180-203: closing a side or its parent forgets the
/// side's agents, and a late hook does not bring them back. A Codex side here is the helper's own `codex app-server`
/// (codex::connection::Connection::side), and no hook binds through one: a side never gets a hook roster, before or
/// after it closes, while the interactive `codex` beside it does.
#[test]
fn a_codex_side_server_binds_no_hook_and_an_interactive_codex_does() {
    struct Child(std::process::Child);
    impl Drop for Child { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }
    struct Root(std::path::PathBuf);
    impl Drop for Root { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
    let root = Root(std::env::temp_dir().join(format!("dispatch-hook-side-{}", std::process::id())));
    std::fs::create_dir_all(&root.0).unwrap();
    // A program named codex (process::stand_in), kept running, its last argument what names a side.
    let codex = crate::process::stand_in(&root.0, "codex");
    let start = |last: &str| {
        let child = std::process::Command::new(&codex).args(["-c", "sleep 30; :", last]).env_clear().env("PATH", "/usr/bin:/bin")
            .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
        let process = crate::process::spawned(child.id());
        (Child(child), process)
    };
    let (_side, server) = start("app-server");
    assert_eq!(process(&server, &server, "codex", None, &[]).map_err(|error| error.kind()), Err(std::io::ErrorKind::NotFound),
               "a side's app-server is no agent a hook can name");
    let (_agent, interactive) = start("resume");
    assert_eq!(process(&interactive, &interactive, "codex", None, &[]).unwrap(), interactive);
}

/// 019 Claude limits: a status line's run (no hook event, a workspace) reaches the helper as the session's windows only;
/// a Codex document of that shape, or a Claude one without a session, is no hook.
#[test]
fn a_claude_status_line_run_is_its_sessions_limits() {
    let line = r#"{"session_id":"00000000-0000-4000-8000-000000000001","cwd":"/work","workspace":{"project_dir":"/work/app"},
        "rate_limits":{"five_hour":{"used_percentage":41.6,"resets_at":1794866400}}}"#;
    let submission = read(Json::parse(line).unwrap(), "claude").unwrap();
    assert_eq!(submission.event, messages::api::ChatHook::Limits(messages::api::ChatHookLimits { windows: vec![
        messages::api::ChatLimitWindow { name: "five_hour".into(), used: Some(42), resets_at: Some(1794866400), group: None }] }));
    assert_eq!(submission.conversation.as_deref(), Some("00000000-0000-4000-8000-000000000001"));
    assert_eq!(submission.directory.as_deref(), Some(&b"/work/app"[..]));
    assert_eq!(submission.answer(None).unwrap(), b"", "the status line shows nothing");
    assert!(read(Json::parse(line).unwrap(), "codex").is_err());
    assert!(read(Json::parse(r#"{"workspace":{}}"#).unwrap(), "claude").is_err());
}

#[test]
fn agy_hooks_report_lifecycle_only() {
    for name in ["PreInvocation","SessionStart","Stop","PreToolUse","PermissionRequest"] {
        let doc=json::Json::parse(&format!(r#"{{"hookEventName":"{name}","conversationId":"12345678-1234-1234-1234-123456789abc","transcriptPath":"/other/path"}}"#)).unwrap();
        let event=super::read(doc,"agy");
        if matches!(name,"PermissionRequest"|"PreToolUse"){assert!(event.is_err());continue}
        let submission=event.unwrap();
        assert!(submission.request.is_none()&&submission.transcript.is_none());
    }
}
