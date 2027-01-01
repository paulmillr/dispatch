use super::*;

const ONE: &str = "01a2d098-0e7a-7360-9760-ffc66be6fbc4";
const TWO: &str = "01a2d098-3433-7a91-be8c-ee60e55bc40c";

fn process() -> api::SshProcess {
    api::SshProcess { pid: 4370, executable: "/opt/fixture/grok".into(), seconds: 1798795955, microseconds: 972325 }
}

fn row(session: &str, pid: u32, start: &str) -> String {
    format!(r#"{{"session_id":"{session}","pid":{pid},{start}"cwd":"/work","opened_at":"2027-01-01T09:32:35.972325Z"}}"#)
}

fn ids(rows: &[String]) -> Vec<String> {
    listed(&format!("[{}]", rows.join(",")), 4370, birth(&process(), false)).into_iter().map(|(session, _)| session).collect()
}

/// A crashed grok leaves its rows; a row counts only for the process that wrote it, never for another with its number.
#[test]
fn only_this_very_process_has_its_conversations() {
    let start = r#""pid_start":1798795955972325,"#;
    assert_eq!(ids(&[row(ONE, 4370, start), row(TWO, 4370, start)]), [ONE, TWO]);
    assert_eq!(ids(&[row(ONE, 4371, start)]), [""; 0], "another process");
    assert_eq!(ids(&[row(ONE, 4370, r#""pid_start":1798790000000000,"#)]), [""; 0], "an earlier one with its number");
    assert_eq!(ids(&[row(ONE, 4370, "")]), [""; 0], "a row that does not say when its process started proves nothing");
    assert_eq!(ids(&[row("../../etc", 4370, start)]), [""; 0], "an id that is a path");
    for listing in ["", "{}", "[1]", "garbage{{{", "[{\"pid\":4370}]"] {
        assert!(listed(listing, 4370, birth(&process(), false)).is_empty(), "{listing}");
    }
}

/// On Linux both Grok and the helper have the kernel's count, ticks since the system started: read as a date, no row was
/// ever this process's and Chat never opened.
#[test]
fn on_linux_a_row_counts_by_the_kernels_own_start_time() {
    let process = api::SshProcess { seconds: 22781, microseconds: 0, ..process() };
    let found = |start: &str| listed(&format!("[{}]", row(ONE, 4370, start)), 4370, birth(&process, true)).len();
    assert_eq!(found(r#""pid_start":22781,"#), 1);
    assert_eq!(found(r#""pid_start":22780,"#), 0, "an earlier one with its number");
    assert_eq!(found(r#""pid_start":1798795955972325,"#), 0);
    assert_eq!(found(""), 0);
}

/// What an earlier Grok left running is told by the time, so a start is a date whatever the system counts in.
#[test]
fn a_start_is_a_date_on_every_system() {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let own = started(&process::identity(std::process::id()).unwrap()).unwrap();
    assert!(own <= now + 2000 && now - own.min(now) < 3_600_000, "{own} at {now}");
}

#[test]
fn a_conversations_folder_is_found_by_its_path_or_by_looking() {
    assert_eq!(encoded("/Users/sam/my work/caf\u{e9}"), "%2FUsers%2Fsam%2Fmy%20work%2Fcaf%C3%A9");
    let root = std::env::temp_dir().join(format!("dispatch-grok-folders-{}", std::process::id()));
    let usual = root.join("sessions/%2Fwork").join(ONE);
    let hashed = root.join("sessions/a-long-path-1f2e3d").join(TWO);
    for folder in [&usual, &hashed] {
        std::fs::create_dir_all(folder).unwrap();
    }
    assert_eq!(directory(&root, "/work", ONE), usual);
    assert_eq!(directory(&root, "/a/long/path", TWO), hashed);
    assert_eq!(directory(&root, "/new", "x"), root.join("sessions/%2Fnew/x"), "not written yet");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_name_is_the_generated_one_else_the_first_summary() {
    assert_eq!(title(r#"{"session_summary":"hello","generated_title":"Harbour  plans\n"}"#).as_deref(), Some("Harbour plans"));
    assert_eq!(title(r#"{"session_summary":"hello","generated_title":""}"#).as_deref(), Some("hello"));
    for summary in ["", "{}", "[]", r#"{"generated_title":3}"#] {
        assert_eq!(title(summary), None, "{summary}");
    }
}

/// A Grok that waits at its prompt prints nothing: looked at before it wrote its list, it stayed without a chat.
#[test]
fn a_quiet_grok_is_looked_at_until_what_is_found_settles() {
    let open = |sessions: &[&str]| vec![(process(), sessions.iter().map(|id| Conversation { session: id.to_string(), ..Default::default() }).collect::<Vec<_>>())];
    let mut settling = Settling::default();
    let mut own = |settling: &mut Settling, found| { settling.own = true; settling.after(found) };
    assert!(settling.after(open(&[ONE])), "new: its name may still come");
    assert!(!own(&mut settling, open(&[ONE])), "settled");
    assert!(settling.after(open(&[ONE, TWO])));
    // One that waits at a question of its own is left alone after a while, and looked at again once that is answered.
    settling.after(open(&[]));
    assert_eq!((0..50).take_while(|_| own(&mut settling, open(&[]))).count(), usize::from(LOOKS) - 1);
    assert!(settling.after(open(&[])), "it printed");
    assert!(own(&mut settling, open(&[ONE])));
    assert!(!own(&mut settling, open(&[ONE])));
}

#[test]
fn groks_folder_is_its_processes_own() {
    let root = |home: &str, grok: &str| root(&[("HOME", home), ("GROK_HOME", grok)].map(|(k, v)| (k.to_owned(), v.to_owned())).into());
    let home = process::test_root().unwrap_or_else(std::env::temp_dir).join("grok-home");
    let home = home.to_str().unwrap();
    assert_eq!(root(home, "").unwrap(), Path::new(home).join(".grok"));
    assert_eq!(root(home, "~/other").unwrap(), Path::new(home).join("other"));
    assert!(root(home, "relative").is_err());
}

#[test]
fn only_an_interactive_grok_is_one_to_chat_with() {
    let configures = |args: &[&str]| crate::launch::configures("grok", &args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>());
    for args in [&[][..], &["fix the tests"], &["--model", "fixture-one"], &["--resume", ONE], &["dashboard"], &["-c"], &["--minimal"]] {
        assert!(configures(args), "{args:?}");
    }
    for args in [&["-p", "hi"][..], &["--single=hi"], &["--prompt-file", "x"], &["agent", "stdio"], &["login"], &["sessions", "list"],
                 &["--version"], &["help"], &["leader", "list"], &["worktree", "gc"]] {
        assert!(!configures(args), "{args:?}");
    }
}

/// A subagent is a conversation beside its parent's, or in the folder it works in.
#[test]
fn a_subagents_tokens_are_in_its_own_transcript() {
    let root = std::env::temp_dir().join(format!("dispatch-grok-spent-{}", std::process::id()));
    let parent = root.join("sessions/%2Fwork").join(ONE).join("updates.jsonl");
    let count = |tokens: u32| format!(r#"{{"timestamp":1,"params":{{"update":{{"sessionUpdate":"agent_message_chunk"}},"_meta":{{"totalTokens":{tokens}}}}}}}"#);
    for (folder, tokens) in [("sessions/%2Felsewhere", 40), ("sessions/%2Fwork", 1337)] {
        let agent = root.join(folder).join(TWO);
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::write(agent.join("updates.jsonl"), format!("{}\n{}\n", count(9), count(tokens))).unwrap();
        assert_eq!(spent(&parent, TWO), Some(tokens.into()));
    }
    assert_eq!((spent(&parent, ONE), spent(&parent, "../%2Fwork")), (None, None));
    std::fs::remove_dir_all(root).unwrap();
}
