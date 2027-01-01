//! Native transcript pages and re-reads (upstream 7a1394fe; 2dc162c9 helper/harnesses/claude/src/archive.test.rs and
//! helper/harnesses/codex/src/follow.test.rs), through the transcript reader the chat part opens.
use super::*;
use std::os::unix::ffi::OsStrExt;

const SESSION: &str = "0b9f6c1e-3a52-4d7e-9c41-5e2f8a7b6c10";
fn uuid(n: usize) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}
/// A question, its answer and the turn's duration (2dc162c9 helper/harnesses/claude/src/archive.test.rs:134-150).
fn turn(n: usize) -> String {
    let (u, a, d) = (uuid(3 * n), uuid(3 * n + 1), uuid(3 * n + 2));
    let m = n % 60;
    format!(
        concat!(
            r#"{{"parentUuid":null,"isSidechain":false,"type":"user","message":{{"role":"user","content":"question {n}"}},"uuid":"{u}","timestamp":"2026-10-20T12:{m:02}:00.000Z","sessionId":"{s}","version":"2.1.302"}}"#,
            "\n",
            r#"{{"parentUuid":"{u}","isSidechain":false,"type":"assistant","message":{{"role":"assistant","model":"claude-example","content":[{{"type":"text","text":"answer {n}"}}],"stop_reason":"end_turn"}},"uuid":"{a}","timestamp":"2026-10-20T12:{m:02}:01.000Z","sessionId":"{s}"}}"#,
            "\n",
            r#"{{"parentUuid":"{a}","isSidechain":false,"type":"system","subtype":"turn_duration","uuid":"{d}","timestamp":"2026-10-20T12:{m:02}:02.000Z","sessionId":"{s}"}}"#,
            "\n"
        ),
        n = n, u = u, a = a, d = d, s = SESSION, m = m
    )
}
fn turns(range: std::ops::Range<usize>) -> String {
    range.map(turn).collect()
}
/// Claude ≥ 2.1.300 logs each API request beside the conversation; no record comes from it (:154-160).
fn blob(n: usize) -> String {
    format!(
        "{{\"type\":\"api-request-blob\",\"sessionId\":\"{SESSION}\",\"hash\":\"h{n}\",\"message\":{{\"role\":\"user\",\"content\":\"{}\"}}}}\n",
        "x".repeat(9_000)
    )
}

/// The bytes a reader read (offset, length), through the source it opens files with.
type Reads = std::sync::Arc<std::sync::Mutex<Vec<(u64, usize)>>>;
#[derive(Debug)]
struct Counted { file: Box<dyn crate::parts::files::source::File>, reads: Reads }
impl state::Source for Counted {
    fn length(&self) -> std::io::Result<u64> { self.file.length() }
    fn read_at(&self, data: &mut [u8], offset: u64) -> std::io::Result<usize> {
        let count = self.file.read_at(data, offset)?;
        self.reads.lock().unwrap().push((offset, count));
        Ok(count)
    }
}
impl crate::parts::files::source::File for Counted {
    fn metadata(&self) -> std::io::Result<crate::parts::files::source::Metadata> { self.file.metadata() }
}
struct Counting { native: crate::parts::files::source::Native, reads: Reads }
impl crate::parts::files::source::Io for Counting {
    fn sequence(&self) -> u64 { self.native.sequence() }
    fn private(&self, root: &std::path::Path) -> std::io::Result<()> { self.native.private(root) }
    fn open(&self, owner: (&str, u64), path: &std::path::Path) -> std::io::Result<Box<dyn crate::parts::files::source::File>> {
        Ok(Box::new(Counted { file: self.native.open(owner, path)?, reads: self.reads.clone() }))
    }
}

/// A transcript file and the reader that opens it.
struct World {
    manager: Manager,
    root: std::path::PathBuf,
    path: std::path::PathBuf,
    reads: Reads,
}
/// A page as the reader hands it over: its generation and what was parsed.
type Read = (String, Vec<(u64, chat::Item)>, messages::api::ChatValue, Option<String>, Option<String>, usize);
impl World {
    fn new(name: &str, bytes: &[u8]) -> Self {
        let root = std::env::temp_dir().join(format!("dispatch-protocol-{}-transcript-{name}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("transcript.jsonl");
        std::fs::write(&path, bytes).unwrap();
        let reads = Reads::default();
        let source = std::sync::Arc::new(Counting { native: Default::default(), reads: reads.clone() });
        let manager = Manager::new(source, root.join("attachments"), Default::default(), "transcripts".into());
        Self { manager, root, path, reads }
    }
    /// The bytes read since the last call, in all.
    fn read(&self) -> usize { std::mem::take(&mut *self.reads.lock().unwrap()).iter().map(|(_, length)| length).sum() }
    /// The pages a change of the file brings (its watch), within `wait`; none: it brought none.
    fn changed(&mut self, wait: std::time::Duration) -> Vec<Read> {
        let until = std::time::Instant::now() + wait;
        while std::time::Instant::now() < until {
            let pages = self.manager.step(0).unwrap();
            if !pages.is_empty() { return pages.into_iter().map(|(_, generation, _, p)| (generation, p.items, p.value, p.context, p.configuration, p.visible)).collect() }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Vec::new()
    }
    fn append(&self, text: &str) {
        use std::io::Write;
        std::fs::OpenOptions::new().append(true).open(&self.path).unwrap().write_all(text.as_bytes()).unwrap();
    }
    /// Opens (or, opened, refreshes) a page, the newest without `earlier`; that page as read. Other pages read meanwhile
    /// (the file's watch fires again when a process forked by a test running beside this one closes the file's write
    /// descriptor it inherited) are not this open's answer.
    fn open(&mut self, key: &str, session: &str, earlier: Option<String>) -> Vec<Read> {
        let path = self.path.as_os_str().as_bytes().to_vec();
        self.manager.open(&messages::api::ChatKeyTranscript { key: key.into(), path, session: session.into(), earlier: earlier.clone(), child: messages::api::ChatChild::Listing }).unwrap();
        for _ in 0.. {
            let pages = self.manager.step(0).unwrap().into_iter().filter(|(k, ..)| k.earlier == earlier).collect::<Vec<_>>();
            if !pages.is_empty() {
                return pages.into_iter().map(|(_, generation, _, p)| (generation, p.items, p.value, p.context, p.configuration, p.visible)).collect();
            }
            std::thread::yield_now();
        }
        unreachable!()
    }
}
impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn a_page_ending_in_request_logs_still_opens_on_the_conversation() {
    // 450 logged requests of 9 KB after the last message: counted, they filled the 400-line,
    // 4 MiB page and the chat opened on no message at all.
    let conversation = turns(0..40);
    let logged = conversation.clone() + &(0..450).map(blob).collect::<String>();
    let page = |name: &str, bytes: &str| World::new(name, bytes.as_bytes()).open("claude", SESSION, None).into_iter()
        .map(|(_, items, value, context, configuration, visible)| (items, value, context, configuration, visible)).collect::<Vec<_>>();
    let expected = page("conversation", &conversation);
    assert_eq!(expected[0].4, 80, "the conversation's questions and answers");
    assert_eq!(page("logged", &logged), expected);
}

/// 16 pages of request logs end a page (2dc162c9 helper/harnesses/claude/src/paging.rs:198) at a line: the
/// conversation right before them is the earlier page, whole.
#[test]
fn a_page_ended_by_request_logs_leaves_the_conversation_to_the_earlier_page() {
    let conversation = turns(0..40);
    let mut logged = conversation.clone();
    for n in 0.. {
        if logged.len() - conversation.len() >= 16 * 4_194_304 { break }
        logged += &blob(n);
    }
    let expected = World::new("bound-conversation", conversation.as_bytes()).open("claude", SESSION, None).remove(0);
    let mut world = World::new("bound", logged.as_bytes());
    assert_eq!(world.open("claude", SESSION, None).remove(0).5, 0, "the newest page holds no message");
    let earlier = world.manager.views.values().next().unwrap().earlier.clone().expect("an earlier page");
    let page = world.open("claude", SESSION, Some(earlier)).remove(0);
    assert_eq!((page.1, page.5), (expected.1, expected.5));
}

/// claude ::an_attribute_change_gives_watching_chats_nothing and codex ::a_reload_of_the_same_rollout_continues_it:
/// the same file at the same size with only its attributes changed (ctime) is the page already read.
#[test]
fn an_attribute_change_rereads_the_same_page() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/chat");
    let read = |name: &str| std::fs::read(fixtures.join(name)).unwrap();
    for (index, (key, session, bytes)) in [
        ("claude", SESSION, turns(0..40).into_bytes()),
        ("claude", "00000000-0000-4000-8000-000000000101", read("archive.jsonl")),
        ("nanocodex", "00000000-0000-7000-8000-000000000001", read("turns-nanocodex.jsonl")),
    ].into_iter().enumerate() {
        let mut world = World::new(&format!("attribute-{index}"), &bytes);
        let opened = world.open(key, session, None);
        assert!(opened[0].5 > 0, "{key}: a page with records");
        let changed = |path: &std::path::Path| { let m = std::fs::metadata(path).unwrap(); (m.ctime(), m.ctime_nsec()) };
        let before = changed(&world.path);
        // chmod: only the inode's change time moves (at the clock's granularity).
        for _ in 0.. {
            std::fs::set_permissions(&world.path, std::fs::Permissions::from_mode(0o600)).unwrap();
            if changed(&world.path) != before { break }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let reread = world.open(key, session, None);
        assert!(reread.iter().all(|page| page == &opened[0]), "{key}");
    }
}

/// The metadata half of codex ::a_reload_of_the_same_rollout_continues_it (2dc162c9
/// helper/harnesses/codex/src/follow.test.rs:8-21): the same file, maybe grown, continues; its attributes don't matter.
#[test]
fn the_same_file_not_shorter_continues() {
    use crate::parts::files::source::Metadata;
    let file = |inode: u64, size: u64, changed: i128| Metadata { regular: true, size, device: 1, inode, modified: 0, changed };
    let reached = file(7, 4_000, 1);
    let cases = [(file(7, 4_000, 2), true), (file(7, 5_000, 2), true), (file(7, 3_000, 2), false), (file(8, 5_000, 2), false),
        (Metadata { modified: 1, ..file(7, 4_000, 2) }, false), (Metadata { regular: false, ..file(7, 4_000, 1) }, false)];
    assert_eq!(cases.clone().map(|(now, _)| super::super::paging::follows(&reached, &now)), cases.map(|(_, continues)| continues));
}

/// A transcript opened again answers with the file as it is now, never the snapshot an earlier open read: upstream's
/// page() reads afresh on every open (2dc162c9 helper/harnesses/claude/src/harness.rs:160-167). Here the file grew a
/// record of another session in place (an append), which a reader seeing the file for the first time refuses.
#[test]
fn an_open_again_answers_with_a_fresh_read() {
    let other = turn(1).replace(SESSION, "00000000-0000-4000-8000-000000000103");
    let grown = turns(0..1) + &other;
    let key = |world: &World| messages::api::ChatKeyTranscript { key: "claude".into(), path: world.path.as_os_str().as_bytes().to_vec(),
        session: SESSION.into(), earlier: None, child: messages::api::ChatChild::Listing };
    let answer = |world: &mut World| -> Vec<u8> {
        for _ in 0.. {
            world.manager.step(0).unwrap();
            if let Some(value) = world.manager.value(&key(world), &chat::Child::Top) { return value }
            std::thread::yield_now();
        }
        unreachable!()
    };
    let mut fresh = World::new("reopen-fresh", grown.as_bytes());
    fresh.manager.open(&key(&fresh)).unwrap();
    let expected = answer(&mut fresh);
    let mut world = World::new("reopen", turns(0..1).as_bytes());
    world.open("claude", SESSION, None);
    std::fs::write(&world.path, &grown).unwrap();
    world.manager.open(&key(&world)).unwrap();
    assert_eq!(world.manager.value(&key(&world), &chat::Child::Top), None, "no answer before the open's own read");
    assert_eq!(answer(&mut world), expected);
}

/// Upstream history.rs's Bash call/result pair, as Claude 2.1.311 records it.
fn bash(call:&str,input:&str,result:&str)->String {
    format!(r#"{{"parentUuid":"p0","isSidechain":false,"type":"assistant","message":{{"role":"assistant","model":"claude-opus-5-5","content":[{{"type":"tool_use","id":"{call}","name":"Bash","input":{input}}}],"stop_reason":"tool_use"}},"uuid":"a-{call}","timestamp":"2026-10-20T12:30:00.000Z","sessionId":"{SESSION}"}}"#)
        +"\n"+&format!(r#"{{"parentUuid":"a-{call}","isSidechain":false,"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"{call}","content":"done"}}]}},"toolUseResult":{result},"uuid":"r-{call}","timestamp":"2026-10-20T12:32:00.000Z","sessionId":"{SESSION}"}}"#)+"\n"
}
fn queued(task:&str)->String {
    format!(r#"{{"type":"queue-operation","operation":"enqueue","timestamp":"2026-10-20T12:40:00.000Z","sessionId":"{SESSION}","content":"<task-notification>\n<task-id>{task}</task-id>\n<status>completed</status>\n<summary>Background command \"Serve the docs\" completed (exit code 0)</summary>\n</task-notification>"}}"#)+"\n"
}
fn feed(parser:&mut super::super::claude::Parser,text:&str)->Vec<messages::api::ChatRecord>{
    parser.page(text.lines().enumerate().map(|(i,line)|(i as u64,line.as_bytes())),Some("p0")).unwrap().items.into_iter().map(|(_,item)|item.record).collect()
}
fn time(text:&str)->i64{super::super::date::parse(text).unwrap()}

#[test]
fn a_background_bash_call_runs_a_shell_until_its_notification_is_queued() {
    let mut parser=super::super::claude::Parser::new(SESSION,Path::new("/attachments"));
    let input=r#"{"command":"python3 -m http.server 8000","description":"Serve the docs","run_in_background":true}"#;
    feed(&mut parser,&bash("toolu_1",input,r#"{"stdout":"","backgroundTaskId":"b1x2y3z4"}"#));
    feed(&mut parser,&bash("toolu_2",r#"{"command":"ls"}"#,r#"{"stdout":"a","exitCode":0}"#));
    let slow=r#"{"command":"make test"}"#;
    feed(&mut parser,&bash("toolu_3",slow,r#"{"backgroundTaskId":"b5","timedOutAfterMs":120000}"#));
    let shells=&parser.value.shells;
    assert_eq!(shells.len(),2);
    assert_eq!((shells[0].id.as_str(),shells[0].name.as_deref(),shells[0].command.as_deref()),("b1x2y3z4",Some("Serve the docs"),Some("python3 -m http.server 8000")));
    assert_eq!((shells[1].id.as_str(),shells[1].name.as_deref(),shells[1].command.as_deref()),("b5",None,Some("make test")));
    assert_eq!(shells[1].started_ms,Some(time("2026-10-20T12:30:00.000Z") as u64));
    let records=feed(&mut parser,&queued("b1x2y3z4"));
    assert!(records.is_empty());
    assert_eq!(parser.value.shells.iter().map(|s|s.id.as_str()).collect::<Vec<_>>(),["b5"]);
    let notice=format!(r#"{{"parentUuid":null,"isSidechain":false,"type":"user","origin":{{"kind":"task-notification"}},"message":{{"role":"user","content":"<task-notification>\n<task-id>b5</task-id>\n<status>failed</status>\n</task-notification>"}},"uuid":"n1","timestamp":"2026-10-20T12:41:00.000Z","sessionId":"{SESSION}"}}"#)+"\n";
    feed(&mut parser,&notice);
    assert!(parser.value.shells.is_empty());
}

fn tool(call:&str,name:&str,input:&str,result:&str,error:bool)->String {
    format!(r#"{{"parentUuid":"p0","isSidechain":false,"type":"assistant","message":{{"role":"assistant","model":"claude-opus-5-5","content":[{{"type":"tool_use","id":"{call}","name":"{name}","input":{input}}}],"stop_reason":"tool_use"}},"uuid":"a-{call}","timestamp":"2026-10-20T12:35:00.000Z","sessionId":"{SESSION}"}}"#)
        +"\n"+&format!(r#"{{"parentUuid":"a-{call}","isSidechain":false,"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"{call}","content":"stopped","is_error":{error}}}]}},"toolUseResult":{result},"uuid":"r-{call}","timestamp":"2026-10-20T12:35:01.000Z","sessionId":"{SESSION}"}}"#)+"\n"
}

/// Claude queues no notification for a shell it stops (Claude Code 2.1.318: `TaskStop`'s result is
/// `{command, message, task_id, task_type}`): the stop itself ends it (upstream history.rs).
#[test]
fn a_stopped_shell_ends_with_its_stop() {
    let mut parser=super::super::claude::Parser::new(SESSION,Path::new("/attachments"));
    let serve=r#"{"command":"python3 -m http.server 8000","description":"Serve the docs","run_in_background":true}"#;
    feed(&mut parser,&bash("toolu_1",serve,r#"{"backgroundTaskId":"b1"}"#));
    feed(&mut parser,&bash("toolu_2",r#"{"command":"sleep 600"}"#,r#"{"backgroundTaskId":"b2"}"#));
    feed(&mut parser,&bash("toolu_3",r#"{"command":"tail -f log"}"#,r#"{"backgroundTaskId":"b3"}"#));
    assert_eq!(parser.value.shells.len(),3);
    // A failed stop (the task already ended, or never was) leaves the shell as it is.
    feed(&mut parser,&tool("toolu_4","TaskStop",r#"{"task_id":"b2"}"#,r#""No task found with ID: b2""#,true));
    assert_eq!(parser.value.shells.len(),3);
    let stop=r#"{"command":"sleep 600","message":"Successfully stopped task: b2 (sleep 600)","task_id":"b2","task_type":"local_bash"}"#;
    feed(&mut parser,&tool("toolu_5","TaskStop",r#"{"task_id":"b2"}"#,stop,false));
    assert_eq!(parser.value.shells.iter().map(|s|s.id.as_str()).collect::<Vec<_>>(),["b1","b3"]);
    // Earlier Claude Code: KillShell, its result naming the shell.
    let kill=r#"{"message":"Successfully killed shell: b3 (tail -f log)","shell_id":"b3"}"#;
    feed(&mut parser,&tool("toolu_6","KillShell",r#"{"shell_id":"b3"}"#,kill,false));
    assert_eq!(parser.value.shells.iter().map(|s|s.id.as_str()).collect::<Vec<_>>(),["b1"]);
    // Another tool's result with a task id is no stop.
    feed(&mut parser,&tool("toolu_7","TaskOutput",r#"{"task_id":"b1"}"#,r#"{"task_id":"b1"}"#,false));
    assert_eq!(parser.value.shells.len(),1);
}

#[test]
fn a_shell_whose_call_lies_before_the_page_still_runs() {
    let mut parser=super::super::claude::Parser::new(SESSION,Path::new("/attachments"));
    let result=format!(r#"{{"parentUuid":"a0","isSidechain":false,"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"toolu_9","content":"Command running in background with ID: b9"}}]}},"toolUseResult":{{"backgroundTaskId":"b9"}},"uuid":"r9","timestamp":"2026-10-20T12:32:00.000Z","sessionId":"{SESSION}"}}"#)+"\n";
    feed(&mut parser,&result);
    let shell=&parser.value.shells[0];
    assert_eq!((shell.id.as_str(),shell.name.as_deref(),shell.command.as_deref()),("b9",None,None));
    assert_eq!(shell.started_ms,Some(time("2026-10-20T12:32:00.000Z") as u64));
    feed(&mut parser,&queued("other"));
    assert_eq!(parser.value.shells.len(),1);
}

#[test]
fn the_title_is_known_once_the_history_is_read() {
    let title=format!("{{\"type\":\"ai-title\",\"aiTitle\":\"Fix the login form\",\"sessionId\":\"{SESSION}\"}}\n");
    let mut world=World::new("title",(turns(0..3)+&title+&turns(3..5)).as_bytes());
    let key=messages::api::ChatKeyTranscript{key:"claude".into(),path:world.path.as_os_str().as_bytes().to_vec(),session:SESSION.into(),earlier:None,child:messages::api::ChatChild::Listing};
    assert_eq!(world.manager.value(&key,&chat::Child::Top),None,"no metadata is claimed before its read");
    assert_eq!(world.open("claude",SESSION,None).remove(0).2.title.as_deref(),Some("Fix the login form"));
}

#[test]
fn queued_shell_notifications_end_tasks_without_filling_the_page() {
    let call=bash("background",r#"{"command":"serve"}"#,r#"{"backgroundTaskId":"b1"}"#).replace("\"p0\"",&format!("\"{}\"",uuid(0)));
    let bytes=turns(0..40)+&call+&(0..500).map(|_|queued("b1")).collect::<String>();
    let mut world=World::new("shell-notifications",bytes.as_bytes());
    let page=world.open("claude",SESSION,None).remove(0);
    assert!(page.2.shells.is_empty());
    assert_eq!(page.1.iter().filter(|(_,item)|item.record.kind==messages::api::ChatKind::USER).count(),40);
}

#[test]
fn latest_shell_state_survives_paging_without_resurrecting_finished_tasks() {
    let call=bash("background",r#"{"command":"serve","description":"Server"}"#,r#"{"backgroundTaskId":"b1"}"#).replace("\"p0\"",&format!("\"{}\"",uuid(0)));
    let mut bytes=turns(0..1)+&call;
    let mut world=World::new("shell-pages",bytes.as_bytes());
    assert_eq!(world.open("claude",SESSION,None).remove(0).2.shells.len(),1);
    bytes+=&turns(1..170);std::fs::write(&world.path,&bytes).unwrap();
    assert_eq!(world.open("claude",SESSION,None).remove(0).2.shells[0].name.as_deref(),Some("Server"));
    bytes+=&queued("b1");std::fs::write(&world.path,&bytes).unwrap();
    assert!(world.open("claude",SESSION,None).remove(0).2.shells.is_empty());
    bytes+=&turns(170..340);std::fs::write(&world.path,&bytes).unwrap();
    assert!(world.open("claude",SESSION,None).remove(0).2.shells.is_empty());
    let mut earlier=world.manager.views.iter().find(|(key,_)|key.earlier.is_none()).unwrap().1.earlier.clone();
    let mut saw_running=false;
    for _ in 0..8 {
        let Some(cursor)=earlier.take()else{break};
        let page=world.open("claude",SESSION,Some(cursor.clone())).remove(0);
        saw_running|=!page.2.shells.is_empty();
        earlier=world.manager.views.iter().find(|(key,_)|key.earlier.as_ref()==Some(&cursor)).unwrap().1.earlier.clone();
    }
    assert!(saw_running,"the older page actually includes the formerly running task");
    assert!(world.open("claude",SESSION,None).remove(0).2.shells.is_empty(),"an older page cannot replace the live task state");
}

/// A rollout's turn boundaries survive its page and the merge the chat part keeps (upstream's native page held them;
/// the old turns test read that page through the old core, removed in 3ba2e5c87): the real nanocodex rollout
/// (fixtures/chat/turns-nanocodex.jsonl) starts one task and completes it, so its page has one turn's start, then its
/// end, of the same turn, and merged they stay, in order.
#[test]
fn a_rollouts_turn_boundaries_survive_its_page_and_merge() {
    let bytes = std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/chat/turns-nanocodex.jsonl")).unwrap();
    let page = World::new("turn-edges", &bytes).open("nanocodex", "00000000-0000-7000-8000-000000000001", None).remove(0);
    let items: Vec<chat::Item> = page.1.into_iter().map(|(_, item)| item).collect();
    let edges = |items: &[chat::Item]| items.iter().filter(|item| matches!(item.record.kind.0, 0 | 1)).map(|item| (item.record.kind.0, item.record.turn.clone())).collect::<Vec<_>>();
    let paged = edges(&items);
    assert_eq!(paged.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(), [0, 1], "one turn started, then ended: {paged:?}");
    assert!(paged[0].1.is_some() && paged[0].1 == paged[1].1, "both edges name the same turn: {paged:?}");
    let mut merged = crate::chat::Chat::default();
    merged.receive(&items, true, false);
    assert_eq!(edges(&merged.records()), paged);
}

/// 0.1.9 helper/harnesses/claude/src/archive.test.rs:430 a_row_answers_with_the_reply_not_a_later_command_or_compaction, on
/// ours: a live chat's list row (backend.rs list(): `last` and `reply_ms` over the page it reads) of a transcript whose newest
/// records are a Terminal `/model`, a compaction and a tool result.
#[test]
fn a_row_answers_with_the_reply_not_a_later_command_or_compaction() {
    let system = |subtype: &str, n: usize, stamp: &str, extra: &str| format!(
        "{{\"parentUuid\":null,\"isSidechain\":false,\"type\":\"system\",\"subtype\":\"{subtype}\",{extra}\"uuid\":\"{}\",\"timestamp\":\"{stamp}\",\"sessionId\":\"{SESSION}\"}}\n",
        uuid(n));
    let tool_result = |n: usize, stamp: &str| format!(
        "{{\"parentUuid\":\"{}\",\"isSidechain\":false,\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"tool_result\",\"tool_use_id\":\"toolu_{n}\",\"content\":\"done\"}}]}},\"uuid\":\"{}\",\"timestamp\":\"{stamp}\",\"sessionId\":\"{SESSION}\"}}\n",
        uuid(7), uuid(n));
    let model = system("local_command", 900, "2026-10-20T13:00:00.000Z",
        "\"content\":\"<local-command-stdout>Set model to `Sonnet 5.5` for this session only</local-command-stdout>\",");
    let compact = system("compact_boundary", 901, "2026-10-20T13:05:00.000Z", "");
    let title = format!("{{\"type\":\"ai-title\",\"aiTitle\":\"Fix the login form\",\"sessionId\":\"{SESSION}\"}}\n");
    let text = turns(0..3) + &title + &model + &compact + &tool_result(902, "2026-10-20T13:06:00.000Z");
    let mut world = World::new("row-reply", text.as_bytes());
    let read = world.open("claude", SESSION, None);
    let mut merge = crate::chat::Chat::default();
    merge.receive(&read[0].1.iter().map(|(_, item)| item.clone()).collect::<Vec<_>>(), true, false);
    let shown = merge.records();
    // The newest record is the tool result; the reply is turn 2's end, after its answer.
    assert_eq!(super::super::backend::last(&shown), (Some("answer 2".into()), Some(time("2026-10-20T13:06:00.000Z"))));
    assert_eq!(super::super::backend::reply_ms(&shown), Some(time("2026-10-20T12:02:02.000Z")));
    assert_eq!(read[0].2.title.as_deref(), Some("Fix the login form"));
}

/// 0.1.9 helper/harnesses/codex/src/overview.test.rs:11 rollout_lines_give_a_row_what_the_page_would, on ours: the list row
/// of a Codex rollout (backend.rs list() over the page it reads): the newest answer (an event's or an item's text, not an
/// analysis message), the newest record's time (a tool call, a turn end), and the reply at the later of the answer and
/// the turn's end (an abort).
#[test]
fn a_rollouts_row_is_its_newest_answer_and_turn_end() {
    let session = "019a0000-0000-7000-8000-000000000001";
    let stamp = "2026-10-20T12:00:01.000Z";
    let lines = [
        format!(r#"{{"timestamp":"2026-10-20T11:59:59.000Z","type":"session_meta","payload":{{"id":"{session}","timestamp":"2026-10-20T11:59:59.000Z","cwd":"/work","originator":"codex_cli_rs","cli_version":"0.167.2","source":"cli"}}}}"#),
        r#"{"timestamp":"2026-10-20T12:00:00.000Z","type":"event_msg","payload":{"type":"task_started","turn_id":"t1","started_at":1792411200}}"#.into(),
        format!(r#"{{"timestamp":"{stamp}","type":"event_msg","payload":{{"type":"agent_message","message":"The tests pass."}}}}"#),
        format!(r#"{{"timestamp":"{stamp}","type":"response_item","payload":{{"type":"message","role":"assistant","content":[{{"type":"output_text","text":"Done."}}]}}}}"#),
        format!(r#"{{"timestamp":"{stamp}","type":"response_item","payload":{{"type":"message","role":"assistant","channel":"analysis","content":[{{"type":"output_text","text":"Thinking."}}]}}}}"#),
        format!(r#"{{"timestamp":"{stamp}","type":"event_msg","payload":{{"type":"token_count","info":null}}}}"#),
        format!(r#"{{"timestamp":"{stamp}","type":"response_item","payload":{{"type":"function_call","name":"shell","arguments":"{{}}","call_id":"c1"}}}}"#),
        r#"{"timestamp":"2026-10-20T12:00:05.000Z","type":"event_msg","payload":{"type":"task_complete","turn_id":"t1","completed_at":1792411205}}"#.into(),
        r#"{"timestamp":"2026-10-20T12:00:06.000Z","type":"event_msg","payload":{"type":"turn_aborted","turn_id":"t2"}}"#.into(),
        "not json".into(),
    ];
    let text = lines.join("\n") + "\n";
    let read = World::new("codex-row", text.as_bytes()).open("codex", session, None).remove(0);
    let mut merge = crate::chat::Chat::default();
    merge.receive(&read.1.into_iter().map(|(_, item)| item).collect::<Vec<_>>(), true, false);
    let shown = merge.records();
    assert_eq!(super::super::backend::last(&shown), (Some("Done.".into()), Some(time("2026-10-20T12:00:06.000Z"))));
    assert_eq!(super::super::backend::reply_ms(&shown), Some(time("2026-10-20T12:00:06.000Z")));
}


/// The newest assistant text a page shows.
fn answer(read: &Read) -> Option<String> {
    read.1.iter().rev().find(|(_, item)| item.record.kind == messages::api::ChatKind::ASSISTANT).map(|(_, item)| item.record.text.clone())
}

/// 0.1.9 helper/core/src/tail.test.rs:260 an_append_is_read_from_the_last_complete_line (and claude archive.rs growth
/// checks), on ours: a live chat's transcript that grew is read from where its last complete line ended, not as a whole
/// page again; an unfinished line is not taken yet.
#[test]
fn an_append_is_read_from_the_last_complete_line() {
    let mut world = World::new("append", turns(0..400).as_bytes());
    let opened = world.open("claude", SESSION, None);
    assert_eq!(answer(&opened[0]).as_deref(), Some("answer 399"));
    let page = world.read();
    assert!(page > 200_000, "the first page is read whole: {page}");
    let next = turn(400);
    let (head, rest) = next.split_at(next.len() / 2);
    world.append(head);
    let pages = world.changed(std::time::Duration::from_secs(2));
    assert!(pages.iter().all(|read| answer(read).as_deref() == Some("answer 399")), "an unfinished line is not taken");
    let partial = world.read();
    assert!(partial < 8_192, "an unfinished line costs its own bytes, not the page: {partial}");
    world.append(rest);
    let pages = world.changed(std::time::Duration::from_secs(5));
    assert_eq!(pages.last().and_then(answer).as_deref(), Some("answer 400"));
    let appended = world.read();
    assert!(appended < 8_192, "an append costs what was appended, not the page: {appended}");
}

/// 0.1.9 helper/core/src/tail.test.rs:216 no_answer_near_the_end_reads_back_to_the_cap (CAP 4 MiB), on ours: a transcript
/// whose title lies further back than that is not read back to it.
#[test]
fn the_title_is_looked_for_back_to_the_cap_only() {
    let title = format!("{{\"type\":\"ai-title\",\"aiTitle\":\"Too far back\",\"sessionId\":\"{SESSION}\"}}\n");
    let text = title + &turns(0..12_000);
    assert!(text.len() > 6 * 1024 * 1024);
    let mut world = World::new("cap", text.as_bytes());
    let opened = world.open("claude", SESSION, None);
    assert_eq!(answer(&opened[0]).as_deref(), Some("answer 11999"));
    assert_eq!(opened[0].2.title, None);
    let read = world.read();
    // Our reverse reader reads 64 KiB blocks: at most a few past the cap.
    assert!(read <= 4 * 1024 * 1024 + 3 * 65_536, "read back no further than 4 MiB: {read}");
}

/// 0.1.9 helper/core/src/tail.test.rs:250 an_unchanged_transcript_costs_a_stat (claude ::an_attribute_change_gives_watching_
/// chats_nothing): a change of the file's attributes only reads no page again.
#[test]
fn an_attribute_change_reads_no_page() {
    let mut rollout = std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/chat/turns-nanocodex.jsonl")).unwrap();
    for n in 0..2_000 {
        rollout.extend(format!("{{\"timestamp\":\"2000-01-01T00:00:01.000Z\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"agent_message\",\"message\":\"answer {n} {}\"}}}}\n", "x".repeat(100)).bytes());
    }
    for (name, key, session, bytes) in [("attributes", "claude", SESSION, turns(0..400).into_bytes()),
                                        ("attributes-codex", "nanocodex", "00000000-0000-7000-8000-000000000001", rollout)] {
        attribute_change_reads_no_page(name, key, session, &bytes);
    }
}
fn attribute_change_reads_no_page(name: &str, key: &str, session: &str, bytes: &[u8]) {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let mut world = World::new(name, bytes);
    let _ = world.open(key, session, None);
    let _ = world.read();
    let changed = |path: &std::path::Path| { let m = std::fs::metadata(path).unwrap(); (m.ctime(), m.ctime_nsec()) };
    let before = changed(&world.path);
    for _ in 0.. {
        std::fs::set_permissions(&world.path, std::fs::Permissions::from_mode(0o600)).unwrap();
        if changed(&world.path) != before { break }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let _ = world.changed(std::time::Duration::from_secs(1));
    let read = world.read();
    assert!(read < 8_192, "{key}: no page read again: {read}");
    // Its lines are still kept: what it grows by next is read alone, not the page again (each read that found the
    // file unchanged dropped them).
    if key == "claude" {
        world.append(&turn(400));
        let pages = world.changed(std::time::Duration::from_secs(5));
        assert_eq!(pages.last().and_then(answer).as_deref(), Some("answer 400"));
        let appended = world.read();
        assert!(appended < 8_192, "{key}: an append after an attribute change costs what was appended: {appended}");
    }
}

/// 0.1.9 helper/core/src/tail.test.rs:315 a_replaced_or_shortened_transcript_is_read_again.
#[test]
fn a_replaced_or_shortened_transcript_is_read_again() {
    let mut world = World::new("replaced", turns(0..5).as_bytes());
    let _ = world.open("claude", SESSION, None);
    let next = world.root.join("next.jsonl");
    std::fs::write(&next, turn(7)).unwrap();
    std::fs::rename(&next, &world.path).unwrap();
    assert_eq!(world.open("claude", SESSION, None).last().and_then(answer).as_deref(), Some("answer 7"));
    std::fs::write(&world.path, turn(3)).unwrap();
    assert_eq!(world.open("claude", SESSION, None).last().and_then(answer).as_deref(), Some("answer 3"));
}

/// 0.1.9 helper/core/src/tail.test.rs:260 for Codex (codex overview.rs reads through tail.rs): a rollout that grew is read
/// from its last complete line, not as a whole page again.
#[test]
fn a_rollouts_append_is_read_from_the_last_complete_line() {
    // A turn as Codex writes one: its start, its settings, the answer, its end.
    let message = |n: usize| format!(concat!(
        "{{\"timestamp\":\"2000-01-01T00:00:01.000Z\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"task_started\",\"turn_id\":\"t{n}\"}}}}\n",
        "{{\"timestamp\":\"2000-01-01T00:00:01.000Z\",\"type\":\"turn_context\",\"payload\":{{\"turn_id\":\"t{n}\",\"cwd\":\"/work\",\"model\":\"gpt-5.5\"}}}}\n",
        "{{\"timestamp\":\"2000-01-01T00:00:01.000Z\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"agent_message\",\"message\":\"answer {n} {x}\"}}}}\n",
        "{{\"timestamp\":\"2000-01-01T00:00:02.000Z\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"task_complete\",\"turn_id\":\"t{n}\"}}}}\n"),
        n = n, x = "x".repeat(100));
    let mut rollout = std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/chat/turns-nanocodex.jsonl")).unwrap();
    for n in 0..2_000 { rollout.extend(message(n).bytes()); }
    let mut world = World::new("append-codex", &rollout);
    let session = "00000000-0000-7000-8000-000000000001";
    let opened = world.open("nanocodex", session, None);
    assert!(answer(&opened[0]).is_some_and(|text| text.starts_with("answer 1999 ")));
    let _ = world.read();
    world.append(&message(2_000));
    let pages = world.changed(std::time::Duration::from_secs(5));
    assert!(pages.last().and_then(answer).is_some_and(|text| text.starts_with("answer 2000 ")));
    let read = world.read();
    assert!(read < 8_192, "an append costs what was appended, not the page: {read}");
}

/// 0.1.9 Pi history.rs:659-663,815-825: session_info names every branch; clearing it restores the first prompt.
#[test]
fn pis_archive_name_is_the_latest_session_name_else_its_first_prompt() {
    let header=r#"{"type":"session","version":3,"id":"s1","timestamp":"2026-11-10T10:00:00.000Z","cwd":"/work"}"#;
    let prompt=r#"{"type":"message","id":"u1","parentId":null,"message":{"role":"user","content":"Fix the login"}}"#;
    let name=r#"{"type":"session_info","id":"n1","parentId":"u1","name":"  Named\n session  "}"#;
    let cleared=r#"{"type":"session_info","id":"n2","parentId":"n1","name":""}"#;
    for (label,rows,wanted) in [
        ("pi-title-first",vec![header,prompt],"Fix the login"),
        ("pi-title-name",vec![header,prompt,name],"Named session"),
        ("pi-title-cleared",vec![header,prompt,name,cleared],"Fix the login"),
    ] {
        let text=rows.join("\n")+"\n";
        let read=World::new(label,text.as_bytes()).open("pi","s1",None).remove(0);
        assert_eq!(read.2.title.as_deref(),Some(wanted));
    }
}

/// A page that starts in a turn's middle names the turn as a page with its start does, also past messages that joined it
/// while Pi worked, wherever the page's edge falls.
#[test]
fn a_pi_page_starts_in_the_turn_its_messages_joined() {
    use super::super::pi::steered;
    let header=r#"{"type":"session","version":3,"id":"s1","timestamp":"2026-11-10T10:00:00.000Z","cwd":"/work"}"#;
    let conversation=steered::conversation();
    // A page holds 200 entries: the shell commands after the conversation move the newest page's edge through it.
    for edge in 1..conversation.len() {
        let mut rows=vec![header.to_owned()];
        rows.extend(conversation.iter().cloned());
        rows.extend((conversation.len()..edge+200).map(|id|steered::row(id,r#"{"role":"bashExecution","command":"true","output":""}"#)));
        let mut world=World::new(&format!("pi-steered-{edge}"),(rows.join("\n")+"\n").as_bytes());
        let newest=world.open("pi","s1",None).remove(0);
        let earlier=world.manager.views.values().next().unwrap().earlier.clone().expect("an earlier page");
        let page=world.open("pi","s1",Some(earlier)).remove(0);
        let items=page.1.iter().chain(&newest.1).map(|(_,item)|&item.record).collect::<Vec<_>>();
        let of=|kind|items.iter().filter(|record|record.kind==kind).map(|record|record.turn.as_deref().unwrap()).collect::<Vec<_>>();
        assert_eq!(of(messages::api::ChatKind(0)),["m0","m9","m11"],"edge {edge}");
        assert_eq!(of(messages::api::ChatKind(1)),["m0","m9","m11"],"edge {edge}");
        assert_eq!(of(messages::api::ChatKind::USER),["m0","m0","m0","m0","m9","m11"],"edge {edge}");
        assert_eq!(of(messages::api::ChatKind(4)),["m0","m0","m0","m9","m11"],"edge {edge}");
        assert!(items.iter().filter(|record|record.id.starts_with("pi-bash-")).all(|record|record.turn.as_deref()==Some("m11")),"edge {edge}");
    }
}

/// 0.1.9 helper/harnesses/claude/src/archive.test.rs:455 (ba4c94696): chat.list's read (ours: its own reader,
/// `Manager::new_listing`) leaves the open chat's page, cursor and generation as they were and gives the chat nothing.
/// Its last block ("what chat.list did before": a newest-page read ends the cursor) is 0.1.9's claude page generation;
/// ours keeps a file's identity across a reread (`select`), so that block is not ours.
#[test]
fn the_list_read_leaves_an_open_chats_page_and_cursor_as_they_were() {
    // 600 lines: the recent page is the last 400.
    let mut world=World::new("list-independent",turns(0..200).as_bytes());
    world.open("claude",SESSION,None);
    let key=world.manager.views.keys().find(|key|key.earlier.is_none()).unwrap().clone();
    let view=&world.manager.views[&key];let before=(view.generation.clone(),view.earlier.clone(),view.cursor.as_ref().map(|cursor|cursor.text(cursor.position)));
    let cursor=before.1.clone().expect("an earlier page");
    let mut summaries=Manager::new_listing(world.manager.source.clone(),world.root.join("attachments"),Default::default(),"list-independent/summaries".into());
    for child in [messages::api::ChatChild::Open,messages::api::ChatChild::Listing] {
        summaries.select(&messages::api::ChatKeyTranscript{key:key.harness.clone(),path:key.path.clone(),session:key.session.clone(),earlier:None,child},None).unwrap();
        for _ in 0..2000 {summaries.step(0).unwrap();if summaries.ready(&key){break}std::thread::sleep(std::time::Duration::from_millis(5));}
    }
    assert_eq!(summaries.row(&key).unwrap().preview.as_deref(),Some("answer 199"));
    let view=&world.manager.views[&key];assert_eq!((view.generation.clone(),view.earlier.clone(),view.cursor.as_ref().map(|cursor|cursor.text(cursor.position))),before);
    assert!(world.changed(std::time::Duration::from_millis(200)).is_empty(),"no page published to the chat");
    // The chat's earlier page still reads.
    assert!(world.open("claude",SESSION,Some(cursor)).iter().any(|page|page.5>0));
    summaries.close();for _ in 0..2000 {summaries.step(0).unwrap();if summaries.finish().unwrap(){break}std::thread::sleep(std::time::Duration::from_millis(5));}assert!(summaries.finish().unwrap());
}

/// 0.1.9 helper/core/src/helper/activity.test.rs:212 (ba4c94696): what the list reads is told only when it changes. Ours:
/// the list's reader is told the listed transcripts each step (backend.rs: `select` each, `retain` them); a transcript it
/// already reads costs no read again, and one no longer listed goes.
#[test]
fn harnesses_are_told_only_when_what_they_list_changes() {
    let world=World::new("listen",turns(0..3).as_bytes());
    let mut list=Manager::new_listing(world.manager.source.clone(),world.root.join("attachments"),Default::default(),"listen/summaries".into());
    let wire=messages::api::ChatKeyTranscript{key:"claude".into(),path:world.path.as_os_str().as_bytes().to_vec(),session:SESSION.into(),earlier:None,child:messages::api::ChatChild::Open};
    let key=Key::from(&wire);let listed=std::collections::BTreeSet::from([key.clone()]);
    let tell=|list:&mut Manager,keys:&std::collections::BTreeSet<Key>|{for key in keys{list.select(&wire,key.leaf.clone()).unwrap();}list.retain(keys);
        for _ in 0..40 {list.step(0).unwrap();std::thread::sleep(std::time::Duration::from_millis(5));}};
    tell(&mut list,&listed);
    assert_eq!(list.row(&key).and_then(|row|row.preview.clone()).as_deref(),Some("answer 2"));
    assert!(world.read()>0);
    tell(&mut list,&listed);
    assert_eq!(world.read(),0,"the same listed transcript: nothing read again");
    tell(&mut list,&Default::default());
    assert!(!list.ready(&key)&&list.row(&key).is_none(),"no longer listed: no longer read");
    list.close();for _ in 0..2000 {list.step(0).unwrap();if list.finish().unwrap(){break}std::thread::sleep(std::time::Duration::from_millis(5));}
}

/// An Agent call, then its result (upstream 82d7d1c history.rs tests; Claude Code 2.1.4xx: a background launch's
/// `toolUseResult` is `{isAsync, status: "async_launched", agentId, description, prompt, outputFile, …}`).
fn agent(call:&str,input:&str,result:&str,text:&str)->String {
    format!(r#"{{"parentUuid":"p0","isSidechain":false,"type":"assistant","message":{{"role":"assistant","model":"claude-opus-5-5","content":[{{"type":"tool_use","id":"{call}","name":"Agent","input":{input}}}],"stop_reason":"tool_use"}},"uuid":"a-{call}","timestamp":"2026-10-20T12:30:00.000Z","sessionId":"{SESSION}"}}"#)
        +"\n"+&format!(r#"{{"parentUuid":"a-{call}","isSidechain":false,"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"{call}","content":[{{"type":"text","text":"{text}"}}]}}]}},"toolUseResult":{result},"uuid":"r-{call}","timestamp":"2026-10-20T12:30:02.000Z","sessionId":"{SESSION}"}}"#)+"\n"
}
fn launched(parser:&super::super::claude::Parser)->Vec<(String,Option<&str>,&str)> {
    parser.launched.iter().map(|a|(a.call.clone(),a.agent.as_deref(),a.kind.as_str())).collect()
}

/// A background agent runs from its call until its task notification, under the id its launch names (upstream 82d7d1c).
#[test]
fn a_background_agent_runs_until_its_notification_is_queued() {
    let mut parser=super::super::claude::Parser::new(SESSION,Path::new("/attachments"));
    let input=r#"{"description":"Review the wire layer","prompt":"Read it.","subagent_type":"general-purpose","run_in_background":true}"#;
    let result=r#"{"isAsync":true,"status":"async_launched","agentId":"ab9c014c","description":"Review the wire layer"}"#;
    feed(&mut parser,&agent("toolu_1",input,result,r"Async agent launched successfully.\nagentId: ab9c014c (internal ID)"));
    assert_eq!(launched(&parser),[("toolu_1".to_owned(),Some("ab9c014c"),"general-purpose")]);
    assert_eq!(parser.launched[0].started_ms,Some(time("2026-10-20T12:30:00.000Z") as u64),"timed from its call");
    feed(&mut parser,&queued("other"));
    assert_eq!(parser.launched.len(),1);
    feed(&mut parser,&queued("ab9c014c"));
    assert!(parser.launched.is_empty());
}

/// A foreground agent runs while its call waits for its result; any other result ends it. One the result's text alone
/// names as launched runs on (upstream 82d7d1c).
#[test]
fn a_foreground_agent_runs_until_its_result() {
    let mut parser=super::super::claude::Parser::new(SESSION,Path::new("/attachments"));
    let call=format!(r#"{{"parentUuid":"p0","isSidechain":false,"type":"assistant","message":{{"role":"assistant","model":"claude-opus-5-5","content":[{{"type":"tool_use","id":"toolu_2","name":"Task","input":{{"description":"Find the callers"}}}}],"stop_reason":"tool_use"}},"uuid":"a-2","timestamp":"2026-10-20T12:31:00.000Z","sessionId":"{SESSION}"}}"#)+"\n";
    feed(&mut parser,&call);
    assert_eq!(launched(&parser),[("toolu_2".to_owned(),None,"general-purpose")]);
    let done=r#"{"status":"completed","agentId":"af00","content":[{"type":"text","text":"Three callers."}]}"#;
    feed(&mut parser,&agent("toolu_2",r#"{"description":"Find the callers"}"#,done,"Three callers."));
    assert!(parser.launched.is_empty());
    feed(&mut parser,&agent("toolu_3",r#"{"description":"Watch the build"}"#,r#"{}"#,r"Async agent launched successfully.\nagentId: ac11 (internal ID)"));
    assert_eq!(launched(&parser),[("toolu_3".to_owned(),Some("ac11"),"general-purpose")]);
}

/// A background agent whose call lies before the page runs from its launch's result; a successful stop naming it ends it
/// (upstream 82d7d1c).
#[test]
fn a_background_agent_whose_call_lies_before_the_page_runs_until_stopped() {
    let mut parser=super::super::claude::Parser::new(SESSION,Path::new("/attachments"));
    let result=format!(r#"{{"parentUuid":"a0","isSidechain":false,"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"toolu_8","content":"Async agent launched successfully."}}]}},"toolUseResult":{{"isAsync":true,"status":"async_launched","agentId":"ad22","description":"Profile the reader"}},"uuid":"r8","timestamp":"2026-10-20T12:33:00.000Z","sessionId":"{SESSION}"}}"#)+"\n";
    feed(&mut parser,&result);
    assert_eq!(launched(&parser),[("toolu_8".to_owned(),Some("ad22"),"agent")]);
    assert_eq!(parser.launched[0].started_ms,Some(time("2026-10-20T12:33:00.000Z") as u64));
    let stop=r#"{"message":"Successfully stopped task: ad22","task_id":"ad22","task_type":"local_agent"}"#;
    feed(&mut parser,&tool("toolu_9","TaskStop",r#"{"task_id":"ad22"}"#,stop,false));
    assert!(parser.launched.is_empty());
}

/// A chat shows the hooks' agents and those the transcript says run that no SubagentStart reached this helper for (one
/// started before the helper: a phone's, after it reconnected), oldest first; never the same agent twice, and none from
/// before the agent's process (upstream 82d7d1c subagents.test.rs), while no hook agent's call is known.
#[test]
fn transcript_agents_fill_in_what_the_hooks_missed() {
    use super::super::claude::{Launched,agents};
    let hooks=[("a2".to_owned(),"general-purpose".to_owned()),("a3".to_owned(),"Explore".to_owned())];
    let entry=|call:&str,agent:Option<&str>,kind:&str,started:u64|Launched{call:call.into(),agent:agent.map(str::to_owned),kind:kind.into(),name:None,started_ms:Some(started)};
    let agents=|hooks:&[(String,String)],launched:&[Launched],since|agents(hooks,launched,since,|_|None).into_iter().map(|agent|agent.kind).collect::<Vec<_>>();
    let transcript=[
        // Before this helper: no hook named it.
        entry("toolu_1",Some("a1"),"general-purpose",1_000),
        // The hooks' a2, by its id.
        entry("toolu_2",Some("a2"),"general-purpose",2_000),
        // A foreground call of the kind of a hook agent: that one.
        entry("toolu_3",None,"Explore",3_000),
        // A foreground call no hook agent can be.
        entry("toolu_4",None,"Plan",4_000),
        // A resumed conversation's, from before the process.
        entry("toolu_0",Some("a0"),"general-purpose",500),
    ];
    assert_eq!(agents(&hooks,&transcript,Some(900)),["general-purpose","general-purpose","Plan","Explore"]);
    assert_eq!(agents(&hooks,&[],None),["general-purpose","Explore"],"the hooks' alone, as they came");
}


/// What stopped a response, which Claude Code writes as if the model had said it, is the notice every agent's error is:
/// it ends the turn, and stands for the reply in a list's preview.
#[test]
fn an_api_error_is_a_notice_that_answers_the_turn() {
    use messages::api::ChatKind;
    let line=|error:&str|format!(r#"{{"type":"assistant","uuid":"e1","sessionId":"{SESSION}","timestamp":"2026-12-28T12:00:00.000Z",{error}"message":{{"id":"m1","role":"assistant","model":"<synthetic>","stop_reason":"stop_sequence","content":[{{"type":"text","text":"Login reached its time limit"}}]}}}}"#);
    let mut parser=super::super::claude::Parser::new(SESSION,Path::new("/attachments"));
    let records=feed(&mut parser,&line(r#""isApiErrorMessage":true,"error":"authentication_failed","#));
    assert_eq!(records.iter().map(|record|record.kind).collect::<Vec<_>>(),[ChatKind::NOTICE,ChatKind::TURN_ENDED]);
    assert_eq!((records[0].title.as_str(),records[0].text.as_str()),(super::super::ERROR,"Login reached its time limit"));
    assert!(super::super::answers(&records[0]));
    let said=feed(&mut parser,&line(""));
    assert_eq!(said[0].kind,ChatKind::ASSISTANT,"the same words from the model are a reply");
    let compacted=messages::api::ChatRecord{kind:ChatKind::NOTICE,text:"Conversation compacted".into(),..Default::default()};
    assert!(!super::super::answers(&compacted));
}

#[test]
fn claude_21330_paste_becomes_prompt_text_with_the_attachment_projected() {
    let mut parser=super::super::claude::Parser::new(SESSION,Path::new("/attachments"));
    let path="/attachments/0123456789abcdef0123456789abcdef/notes.txt";
    let prompt=r#"\n\n<pasted_content id=\"a1\">\nline one\nline two\n\nPATH\n</pasted_content id=\"a1\">\n"#.replace("PATH",path);
    let input=format!(r#"{{"type":"user","uuid":"p0","sessionId":"{SESSION}","message":{{"role":"user","content":"{prompt}"}}}}"#);
    let records=feed(&mut parser,&input);
    let user=records.iter().find(|r|r.kind==messages::api::ChatKind::USER).expect("user record");
    assert_eq!(user.text,"line one\nline two");
    assert!(matches!(user.content.as_slice(),[messages::api::ChatContent::File(file)] if file.path.as_deref()==Some(path.as_bytes())));
}
