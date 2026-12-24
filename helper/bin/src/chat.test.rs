use crate::carried::old::Old;
use crate::replays::{chat::Chats, read, recordings};
use std::path::Path;

fn lines(text: &str) -> Vec<Old> {
    text.lines().map(|line| Old::json(core::json::Json::parse(line.as_bytes()).unwrap().root())).collect()
}

/// Every chat.open call of the fixture recordings (claude, codex and pi chats) through the bridge's chat: its turns
/// and items are the app's.
/// `fixtures/chat/oracle.jsonl` is what the app's own item code (Dispatch/Chat, run on the same calls' records)
/// built: one line per call, in the order the calls are read.
#[test]
fn the_fixtures_chats_are_the_apps() {
    let root = std::env::temp_dir().join(format!("dispatch-helper-chat-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut chats = Chats::default();
    chats.dump = Some(root.clone());
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    for recording in ["replays", "chat/replays"].iter().flat_map(|folder| recordings(&fixtures.join(folder)).unwrap()) {
        read(&recording.path, |message| chats.visit(&recording.test, message)).unwrap();
        chats.done(&recording.test).unwrap();
    }
    let ours = lines(&std::fs::read_to_string(root.join("items.jsonl")).unwrap());
    let apps = lines(&std::fs::read_to_string(fixtures.join("chat/oracle.jsonl")).unwrap());
    let differs: Vec<Option<String>> = ours.iter().zip(&apps).map(|(a, b)| a.differs(b)).collect();
    assert_eq!((ours.len(), differs), (apps.len(), vec![None; apps.len()]));
    std::fs::remove_dir_all(&root).unwrap();
}
