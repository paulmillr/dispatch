//! Upstream 0.1.6 projects.test.rs, on chat.projects' rows.
use super::*;
use std::time::{Duration, SystemTime};

fn session(path: &Path, header: &str, age: u64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("{header}\n{{\"type\":\"other\"}}\n")).unwrap();
    let time = SystemTime::now() - Duration::from_secs(age);
    fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
}

#[test]
fn folders_from_every_agents_sessions_newest_first() {
    let root = std::env::temp_dir().join(format!("projects-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let (claude, codex, pi) = (root.join("claude"), root.join("codex"), root.join("pi"));
    let work = root.join("work");
    fs::create_dir_all(&work).unwrap();
    let work_text = work.to_str().unwrap();
    session(&claude.join("projects/-work/a.jsonl"), &format!(r#"{{"type":"user","cwd":"{work_text}"}}"#), 300);
    session(&claude.join("projects/-gone/b.jsonl"), r#"{"type":"user","cwd":"/nonexistent/gone"}"#, 100);
    session(&codex.join("sessions/2026/10/18/rollout-1.jsonl"),
        &format!(r#"{{"type":"session_meta","payload":{{"id":"x","cwd":"{work_text}"}}}}"#), 10);
    session(&pi.join("sessions/--work--/s.jsonl"), r#"{"type":"session","cwd":"relative/ignored"}"#, 5);
    // Grok's newest conversation in a folder, not one it only opened.
    let grok = root.join("grok");
    for (conversation, folder, age) in [("a", work_text, 200), ("b", "/nonexistent/moored", 400)] {
        let conversation = grok.join("sessions").join(age.to_string()).join(conversation);
        session(&conversation.join("updates.jsonl"), "{}", age);
        fs::write(conversation.join("summary.json"), format!(r#"{{"info":{{"id":"x","cwd":"{folder}"}}}}"#)).unwrap();
    }
    fs::create_dir_all(grok.join("sessions/empty/c")).unwrap();
    let rows = collect(Some(&claude), Some(&codex), Some(&pi), Some(&grok), 10).projects;
    assert_eq!(rows.len(), 3, "the relative Pi cwd is not a folder");
    assert_eq!(rows[0].path, work_text.as_bytes(), "Codex touched it last");
    assert_eq!(rows[0].agents, ["claude", "codex", "grok"]);
    assert_eq!((rows[2].path.as_slice(), &rows[2].agents), (b"/nonexistent/moored".as_slice(), &vec!["grok".to_owned()]));
    assert!(rows[0].exists);
    assert_eq!(rows[1].path, b"/nonexistent/gone");
    assert!(!rows[1].exists);
    assert!(rows[0].time_ms > rows[1].time_ms);
    assert_eq!(collect(None, Some(&codex), None, None, 1).projects.len(), 1);
    fs::remove_dir_all(&root).unwrap();
}

/// A limit past 200 is refused; 0 is the default.
#[test]
fn a_limit_past_two_hundred_is_refused() {
    let mut projects = Projects::new(crate::tape::Tape::default(), "chat/test/projects".into(), PathBuf::from("/nonexistent"));
    assert_eq!(projects.start(1, &api::ChatProjectsParams { limit: 201 }).unwrap_err().kind(), io::ErrorKind::InvalidInput);
    projects.close();
}
