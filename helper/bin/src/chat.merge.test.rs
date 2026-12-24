use super::*;
use messages::api::ChatRecord;

fn assistant(id: &str, text: &str) -> chat::Item {
    chat::Item { record: ChatRecord { id: id.into(), turn: Some("turn".into()), kind: ChatKind::ASSISTANT, text: text.into(), ..Default::default() }, ..Default::default() }
}

/// A message streamed in 10,000 deltas, each the whole text so far (as Codex and Pi deliver one): the chat keeps one
/// identity for it, not one per delta, and shows its last text.
#[test]
fn a_streamed_message_keeps_one_identity_whatever_its_deltas() {
    let mut chat = Chat::default();
    let mut text = String::new();
    for delta in 0..10_000 {
        text.push_str(&format!("{delta} "));
        chat.receive(&[assistant("reply", &text)], false, false);
    }
    assert_eq!((chat.seen.len(), chat.latest.len()), (0, 1));
    assert_eq!(chat.records().iter().map(|item| item.record.text.as_str()).collect::<Vec<_>>(), [text.as_str()]);
    // A repeated delivery of the same delta changes nothing; a page repeating it is the same record.
    let before = chat.records();
    chat.receive(&[assistant("reply", &text)], false, false);
    chat.receive(&[assistant("reply", &text)], true, false);
    assert_eq!(chat.records(), before);
}

/// Records handed out are shared with the chat, each with the digest made when it was merged: reading them hashes
/// nothing, and a delta hashes only its own item.
#[test]
fn a_delta_hashes_only_its_item() {
    let mut chat = Chat::default();
    let history = (0..50).map(|i| assistant(&format!("old-{i}"), &"history ".repeat(100))).collect::<Vec<_>>();
    chat.receive(&history, true, false);
    let first = chat.shared();
    let before = DIGESTS.with(std::cell::Cell::get);
    let again = chat.shared();
    assert_eq!(DIGESTS.with(std::cell::Cell::get), before, "reading hashes nothing");
    assert!(first.iter().zip(&again).all(|(a, b)| Rc::ptr_eq(&a.0, &b.0) && a.1 == b.1));
    chat.receive(&[assistant("new", "a")], false, false);
    chat.receive(&[assistant("new", "ab")], false, false);
    assert_eq!(DIGESTS.with(std::cell::Cell::get) - before, 2, "one digest per delta, of the item it changed");
    let shared = chat.shared();
    assert!(first.iter().zip(&shared).all(|(a, b)| Rc::ptr_eq(&a.0, &b.0)), "the items no delta touched are the same");
    assert_eq!(shared.last().map(|(item, digest)| (item.record.text.as_str(), *digest == super::digest(item))), Some(("ab", true)));
}
