//! A limits read's steps (019 claude limits.test.rs): what it writes, that the file goes back byte for byte, and what it
//! refuses.
use super::*;

const COMMAND: &str = "'/home/sam/.dispatch/bin/dispatch-helper' hook claude";

fn json(text: &str) -> Json { Json::parse(text).unwrap() }

fn folder(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("dispatch-claude-limits-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn only_a_status_lines_json_counts_as_one() {
    assert!(status_line(&json(r#"{"session_id":"s","workspace":{"project_dir":"/work"}}"#)));
    assert!(!status_line(&json(r#"{"hook_event_name":"Stop","workspace":{}}"#)));
    assert!(!status_line(&json(r#"{"session_id":"s"}"#)));
}

#[test]
fn windows_keep_what_claude_reports_and_nothing_invented() {
    let window = |name: &str, used, resets| ChatLimitWindow { name: name.into(), used: Some(used), resets_at: Some(resets), group: None };
    assert_eq!(windows(&json(r#"{"rate_limits":{"seven_day":{"used_percentage":18,"resets_at":1794866400}}}"#)), [window("seven_day", 18, 1794866400)]);
    assert_eq!(windows(&json(r#"{"rate_limits":{"five_hour":{"used_percentage":41.6,"resets_at":1794866400},"seven_day":{"resets_at":1}}}"#)),
        [window("five_hour", 42, 1794866400)]);
    assert!(windows(&json(r#"{"workspace":{}}"#)).is_empty());
    assert!(windows(&json(r#"{"rate_limits":{"five_hour":{"used_percentage":-1,"resets_at":5}}}"#)).is_empty());
}

#[test]
fn settings_gain_the_status_line_and_keep_the_rest() {
    let after = json(std::str::from_utf8(&with_status_line(Some(br#"{"model":"sonnet"}"#), COMMAND).unwrap()).unwrap());
    assert_eq!(after.get("model").and_then(Json::text), Some("sonnet"));
    assert_eq!(entry(&after), Some(COMMAND));
}

#[test]
fn a_folders_own_status_line_or_broken_settings_are_left_alone() {
    let code = |before: &[u8]| with_status_line(Some(before), COMMAND).unwrap_err().to_string();
    assert!(code(br#"{"statusLine":{"type":"command","command":"x"}}"#).starts_with("unavailable:"));
    assert!(code(b"not json").starts_with("settings:"));
    assert!(code(b"[]").starts_with("settings:"));
}

#[test]
fn repair_takes_out_only_this_helpers_entry() {
    let ours = format!(r#"{{"model":"sonnet","statusLine":{{"type":"command","command":{COMMAND:?}}}}}"#);
    let kept = json(std::str::from_utf8(&without_status_line(ours.as_bytes(), COMMAND).unwrap()).unwrap());
    assert!(kept.get("statusLine").is_none());
    assert_eq!(kept.get("model").and_then(Json::text), Some("sonnet"));
    let alone = format!(r#"{{"statusLine":{{"type":"command","command":{COMMAND:?}}}}}"#);
    assert_eq!(without_status_line(alone.as_bytes(), COMMAND), Some(Vec::new()));
    assert_eq!(without_status_line(br#"{"statusLine":{"type":"command","command":"theirs"}}"#, COMMAND), None);
    assert_eq!(without_status_line(br#"{"model":"sonnet"}"#, COMMAND), None);
}

/// A folder with no `.claude` gets one for the read; the file and the folder go again.
#[test]
fn a_new_file_and_folder_are_removed_again() {
    let root = folder("new");
    let written = set(&root, COMMAND).unwrap();
    assert!(written.made_folder);
    assert_eq!(entry(&json(&std::fs::read_to_string(root.join(".claude/settings.local.json")).unwrap())), Some(COMMAND));
    assert_eq!(decode(&encode(&written)).unwrap(), written);
    restore(&written).unwrap();
    assert!(!root.join(".claude").exists());
    std::fs::remove_dir_all(&root).unwrap();
}

/// The user's file comes back byte for byte; one changed since the read wrote it is left for the next status line.
#[test]
fn the_users_file_comes_back_byte_for_byte_and_a_changed_one_is_left() {
    let root = folder("kept");
    std::fs::create_dir(root.join(".claude")).unwrap();
    let path = root.join(".claude/settings.local.json");
    let mine = b"{ \"model\" : \"sonnet\" }";
    std::fs::write(&path, mine).unwrap();
    let written = set(&root, COMMAND).unwrap();
    assert!(!written.made_folder);
    restore(&written).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), mine);
    let written = set(&root, COMMAND).unwrap();
    std::fs::write(&path, b"{}").unwrap();
    restore(&written).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"{}");
    std::fs::remove_dir_all(&root).unwrap();
}

/// A dead read's line is taken out by the next status line run; nothing else is touched.
#[test]
fn a_dead_reads_line_is_repaired() {
    let root = folder("repair");
    set(&root, COMMAND).unwrap();
    repair(&root, COMMAND).unwrap();
    assert!(!root.join(".claude/settings.local.json").exists());
    std::fs::write(root.join(".claude/settings.local.json"), br#"{"statusLine":{"type":"command","command":"theirs"}}"#).unwrap();
    repair(&root, COMMAND).unwrap();
    assert!(root.join(".claude/settings.local.json").exists());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_read_names_its_requester_and_a_dead_routed_read_is_repaired() {
    let routed=reading_command(COMMAND,Some(Path::new("/private/a'b/h0123"))).unwrap();
    assert_eq!(routed,format!("{COMMAND} '/private/a'\\''b/h0123'"));
    let after=with_status_line(Some(br#"{"model":"sonnet"}"#),&routed).unwrap();
    let repaired=without_status_line(&after,COMMAND).unwrap();
    let kept=json(std::str::from_utf8(&repaired).unwrap());
    assert_eq!(kept.get("model").and_then(Json::text),Some("sonnet"));
    assert!(kept.get("statusLine").is_none());
    assert_eq!(reading_command(COMMAND,None).unwrap(),COMMAND);
}

/// A read writes the settings file as the installs do (chat write.rs, as 0.1.11 did): a new file put in its place
/// whole, never the user's file truncated and written again, so a reader of the old file, or an interruption, never
/// sees it cut short; putting it back is the same.
#[test]
fn the_settings_file_is_replaced_whole_never_rewritten_in_place() {
    use std::io::Read;
    let root = folder("atomic");
    std::fs::create_dir(root.join(".claude")).unwrap();
    let path = root.join(".claude/settings.local.json");
    let mine = b"{ \"model\" : \"sonnet\" }";
    std::fs::write(&path, mine).unwrap();
    let mut before = std::fs::File::open(&path).unwrap();
    let written = set(&root, COMMAND).unwrap();
    let mut seen = Vec::new();
    before.read_to_end(&mut seen).unwrap();
    assert_eq!(seen, mine, "the user's file was not truncated and written over");
    let mut during = std::fs::File::open(&path).unwrap();
    restore(&written).unwrap();
    let mut seen = Vec::new();
    during.read_to_end(&mut seen).unwrap();
    assert_eq!((seen, std::fs::read(&path).unwrap()), (written.after.clone(), mine.to_vec()));
    std::fs::remove_dir_all(&root).unwrap();
}
