//! The typed record of Codex's image-only user turn (upstream core/api/attachment.rs typed).
use super::*;
use messages::api::{ChatContent,ChatContentFile};

#[test]
fn image_only_user_records_keep_the_typed_text_and_image() {
    let line=br#"{"type":"event_msg","payload":{"type":"user_message","message":"[Image #1]","images":["data:image/png;base64,fixture"],"turn_id":"turn"}}"#;
    let (saved,_)=records([(0,line.as_slice())],"session",None).unwrap();
    let native=decode(br#"{"threadId":"session","turnId":"turn","item":{"type":"userMessage","id":"native-user","content":[{"type":"text","text":"[Image #1]"},{"type":"image","url":"data:image/png;base64,fixture"}]}}"#).unwrap();
    let live=Live::default().read("item/completed",&native).unwrap();
    let saved=&saved.items[0].1.record;
    let live=&live[0].record;
    let id=format!("user-{}",key(b"[Image #1]"));
    for (source,record) in [("saved",saved),("live",live)] {
        assert_eq!(record.kind,ChatKind::USER,"{source}");
        assert_eq!(record.id,id,"projection preserves the producer's record identity: {source}");
        assert_eq!(record.turn.as_deref(),Some("turn"),"{source}");
        assert_eq!((&record.text,&record.content),(&String::new(),&vec![ChatContent::File(ChatContentFile{image:true,path:None,name:None})]),"the typed prompt has no text and one real image: {source}");
    }
}

#[test]
fn image_placeholder_text_without_an_image_stays_literal() {
    let line=br#"{"type":"event_msg","payload":{"type":"user_message","message":"[Image #1]","turn_id":"turn"}}"#;
    let (saved,_)=records([(0,line.as_slice())],"session",None).unwrap();
    let native=decode(br#"{"threadId":"session","turnId":"turn","item":{"type":"userMessage","id":"native-user","content":[{"type":"text","text":"[Image #1]"}]}}"#).unwrap();
    let live=Live::default().read("item/completed",&native).unwrap();
    for record in [&saved.items[0].1.record,&live[0].record] {
        assert_eq!(record.text,"[Image #1]");
        assert!(record.content.is_empty());
    }
}

/// A turn that failed says why in the transcript, as a notice before its end, with one id on every reload; a turn that
/// ended well adds none (upstream 0.1.10 harnesses/codex/src/history.test.rs, ported to this projection).
#[test]
fn a_failed_turn_says_why_in_a_notice_before_its_end() {
    let meta=br#"{"timestamp":"2026-11-14T01:00:00.000Z","type":"session_meta","payload":{"id":"thread-fixture"}}"#;
    let started=br#"{"timestamp":"2026-11-14T01:00:01.000Z","type":"event_msg","payload":{"type":"task_started","turn_id":"turn-1","started_at":1794619505}}"#;
    let failed=br#"{"timestamp":"2026-11-14T01:05:00.000Z","type":"event_msg","payload":{"type":"task_complete","turn_id":"turn-1","completed_at":1794619804,"last_agent_message":null,"error":{"message":"This response cannot be shown: the session was not authenticated with a hardware key.","codex_error_info":"cyber_policy"}}}"#;
    let (page,_)=records([(0,meta.as_slice()),(1,started.as_slice()),(2,failed.as_slice())],"thread-fixture",None).unwrap();
    let kinds:Vec<_>=page.items.iter().map(|(_,item)|item.record.kind).collect();
    assert_eq!(kinds,[ChatKind::TURN_STARTED,ChatKind::NOTICE,ChatKind::TURN_ENDED]);
    let notice=&page.items[1].1.record;
    assert_eq!(notice.id,"turn-error:turn-1");
    assert_eq!(notice.title,crate::parts::chat::ERROR);
    assert_eq!(notice.turn.as_deref(),Some("turn-1"));
    assert!(notice.text.contains("hardware key"));
    assert_eq!(notice.time_ms,Some(1794619804000));
    assert!(!page.value.busy);
    assert_eq!(page.value.attention,None,"a failed turn asks nothing of the terminal");
    let (again,_)=records([(0,meta.as_slice()),(1,started.as_slice()),(2,failed.as_slice())],"thread-fixture",None).unwrap();
    assert_eq!(again.items[1].1.record.id,notice.id,"the same notice with the same id on reload");

    let ended=br#"{"timestamp":"2026-11-14T01:05:00.000Z","type":"event_msg","payload":{"type":"task_complete","turn_id":"turn-1","completed_at":1794619804,"last_agent_message":"Done."}}"#;
    let (page,_)=records([(0,meta.as_slice()),(1,started.as_slice()),(2,ended.as_slice())],"thread-fixture",None).unwrap();
    assert!(page.items.iter().all(|(_,item)|item.record.kind!=ChatKind::NOTICE));
}
