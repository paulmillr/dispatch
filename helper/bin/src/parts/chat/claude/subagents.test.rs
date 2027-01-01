//! A folder as Claude Code 2.1.358 keeps its subagents in, with fictional work.
use super::*;
use super::super::{agents, Launched};

const SESSION: &str = "0c6f4a7e-1111-4222-8333-444455556666";

struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("dispatch-claude-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(SESSION).join("subagents")).unwrap();
        Self(root)
    }
    fn transcript(&self) -> PathBuf { self.0.join(format!("{SESSION}.jsonl")) }
    fn write(&self, name: &str, text: &str) { std::fs::write(self.0.join(SESSION).join("subagents").join(name), text).unwrap() }
    fn read(&self, id: &str, known: &Known) -> Known {
        let query = value::list(vec![value::list(vec![value::bytes(self.transcript().as_os_str().as_bytes()), encode(id, known)])]).encoded();
        rows(&read(&query).unwrap()).unwrap().pop().unwrap().1
    }
}
impl Drop for Folder { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }

fn said(tokens: u64) -> String {
    format!("{{\"type\":\"assistant\",\"isSidechain\":true,\"message\":{{\"id\":\"m\",\"usage\":{{\"input_tokens\":2,\"cache_read_input_tokens\":{tokens},\"cache_creation_input_tokens\":30,\"output_tokens\":8}}}}}}\n")
}

#[test]
fn a_subagents_files_tell_its_task_its_call_and_its_tokens() {
    let folder = Folder::new("files");
    let nothing = folder.read("a1", &Known::default());
    assert_eq!((&nothing.name, nothing.tokens, nothing.misses), (&None, None, 1), "not written yet");
    folder.write("agent-a1.meta.json", r#"{"agentType":"Explore","description":"Look  around\nthe harbour","toolUseId":"toolu_1","model":"m"}"#);
    folder.write("agent-a1.jsonl", &format!("{}{}{}", said(100), said(1960), "{\"type\":\"user\",\"message\":{\"content\":\"\\\"assistant\\\" said so\"}}\n"));
    let known = folder.read("a1", &nothing);
    assert_eq!((known.name.as_deref(), known.call.as_deref(), known.tokens), (Some("Look around the harbour"), Some("toolu_1"), Some(2000)));
    // A line still being written is none yet, and a large result after the model's words does not hide them.
    folder.write("agent-a1.jsonl", &format!("{}{{\"type\":\"user\",\"text\":\"{}\"}}\n{{\"type\":\"assistant\",\"mess", said(2960), "x".repeat(300_000)));
    assert_eq!(folder.read("a1", &known).tokens, Some(3000));
    // The same length again is not read again.
    let settled = folder.read("a1", &known);
    std::fs::remove_file(folder.0.join(SESSION).join("subagents/agent-a1.meta.json")).unwrap();
    assert_eq!(folder.read("a1", &settled), settled);
}

#[test]
fn an_id_that_is_a_path_is_never_looked_for() {
    for id in ["../a1", "a/b", "", "a.b", &"a".repeat(129)] {
        assert!(!safe(id), "{id}");
    }
    assert!(safe("a44565d0738c9414f") && safe("agent_1-b"));
    let mut reader = Reader::new(Tape::default(), "test/subagents".into());
    assert_eq!(reader.deadline(&[(PathBuf::from("/p/s.jsonl"), "../x".into())]), None);
    assert!(!reader.step(0, &[(PathBuf::from("/p/s.jsonl"), "../x".into())]).unwrap() && !reader.reading);
    reader.close();
    assert!(reader.finish().unwrap());
}

/// Read at once and then every `PACE` while one runs; nothing wakes the helper without any.
#[test]
fn a_reader_paces_its_reads_and_forgets_who_ended() {
    let folder = Folder::new("reader");
    folder.write("agent-a1.meta.json", r#"{"description":"Look around","toolUseId":"toolu_1"}"#);
    folder.write("agent-a1.jsonl", &said(960));
    let running = vec![(folder.transcript(), "a1".to_owned())];
    let mut reader = Reader::new(Tape::default(), "test/subagents".into());
    assert_eq!((reader.deadline(&running), reader.deadline(&[])), (Some(0), None));
    let mut read = |reader: &mut Reader, now: u64, running: &[Running]| {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut changed = reader.step(now, running).unwrap();
        while reader.reading {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(std::time::Duration::from_millis(2));
            changed |= reader.step(now, running).unwrap();
        }
        changed
    };
    assert!(read(&mut reader, 0, &running));
    assert_eq!(reader.known("a1").and_then(|known| known.tokens), Some(1000));
    assert_eq!(reader.deadline(&running), Some(PACE));
    assert!(!read(&mut reader, PACE, &running), "nothing new");
    folder.write("agent-a1.jsonl", &format!("{}{}", said(960), said(4960)));
    assert!(!read(&mut reader, PACE + 1, &running), "not yet");
    assert!(read(&mut reader, 2 * PACE, &running));
    assert_eq!(reader.known("a1").and_then(|known| known.tokens), Some(5000));
    read(&mut reader, 3 * PACE, &[(folder.transcript(), "a2".into())]);
    assert!(reader.known("a1").is_none());
    reader.close();
    while !reader.finish().unwrap() { let _ = reader.worker.step(); }
}

/// With the call its file names, a hook's agent is told from another of its kind, and has the call's start and task.
#[test]
fn a_hook_agent_is_matched_to_its_call() {
    let hooks = [("a1".to_owned(), "Explore".to_owned())];
    let call = |call: &str, name: &str, started: u64| Launched { call: call.into(), agent: None, kind: "Explore".into(), name: Some(name.into()), started_ms: Some(started) };
    let launched = [call("toolu_0", "Count the boats", 1000), call("toolu_1", "Look around", 2000)];
    let shown = |known: Option<&Known>| agents(&hooks, &launched, None, |id| known.filter(|_| id == "a1")).into_iter()
        .map(|agent| (agent.id, agent.name, agent.tokens, agent.started_ms)).collect::<Vec<_>>();
    assert_eq!(shown(None), [("a1".into(), None, None, None)], "either could be it");
    let known = Known { name: Some("Look around".into()), call: Some("toolu_1".into()), tokens: Some(7), ..Default::default() };
    assert_eq!(shown(Some(&known)), [("toolu_0".into(), Some("Count the boats".into()), None, Some(1000)), ("a1".into(), Some("Look around".into()), Some(7), Some(2000))]);
}
