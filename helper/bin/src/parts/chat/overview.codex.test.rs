//! 0.1.9 helper/harnesses/codex/src/overview.test.rs (ba4c94696): a rollout line gives the list row what the chat's page
//! would (its record's time, an answer, a turn's start or end), through ours' codex projection (`classify`).
use super::*;

fn line(text:&str)->Line {
    let key=Key{harness:"codex".into(),path:Vec::new(),session:"019a0000-0000-7000-8000-000000000001".into(),earlier:None,leaf:None};
    classify(&key,Path::new("/attachments"))(text.as_bytes())
}
fn at(stamp:&str)->Option<i64>{super::super::date::parse(stamp)}

#[test]
fn rollout_lines_give_a_row_what_the_page_would(){
    let stamp="2026-10-20T12:00:01.000Z";
    let started=line(r#"{"timestamp":"2026-10-20T12:00:00.000Z","type":"event_msg","payload":{"type":"task_started","turn_id":"t1","started_at":1792411200}}"#);
    assert_eq!((started.time_ms,started.started),(Some(1_792_411_200_000),Some(1_792_411_200_000)));

    let answer=line(&format!(r#"{{"timestamp":"{stamp}","type":"event_msg","payload":{{"type":"agent_message","message":"The tests pass."}}}}"#));
    assert_eq!(answer.answer,Some(("The tests pass.".into(),at(stamp))));
    assert_eq!(answer.time_ms,at(stamp));

    let item=line(&format!(r#"{{"timestamp":"{stamp}","type":"response_item","payload":{{"type":"message","role":"assistant","content":[{{"type":"output_text","text":"Done."}}]}}}}"#));
    assert_eq!(item.answer,Some(("Done.".into(),at(stamp))));

    // Analysis-channel messages and token counts are no records.
    let analysis=line(&format!(r#"{{"timestamp":"{stamp}","type":"response_item","payload":{{"type":"message","role":"assistant","channel":"analysis","content":[{{"type":"output_text","text":"Thinking."}}]}}}}"#));
    assert_eq!(analysis,Line::default());
    let tokens=line(&format!(r#"{{"timestamp":"{stamp}","type":"event_msg","payload":{{"type":"token_count","info":null}}}}"#));
    assert_eq!(tokens,Line::default());

    // A tool call is a record (the newest time), not an answer.
    let call=line(&format!(r#"{{"timestamp":"{stamp}","type":"response_item","payload":{{"type":"function_call","name":"shell","arguments":"{{}}","call_id":"c1"}}}}"#));
    assert_eq!((call.time_ms,call.answer),(at(stamp),None));

    let ended=line(r#"{"timestamp":"2026-10-20T12:00:05.000Z","type":"event_msg","payload":{"type":"task_complete","turn_id":"t1","completed_at":1792411205}}"#);
    assert_eq!((ended.time_ms,ended.ended),(Some(1_792_411_205_000),Some(1_792_411_205_000)));
    let aborted=line(r#"{"timestamp":"2026-10-20T12:00:06.000Z","type":"event_msg","payload":{"type":"turn_aborted","turn_id":"t2"}}"#);
    assert_eq!(aborted.ended,at("2026-10-20T12:00:06.000Z"));

    assert_eq!(line("not json"),Line::default());
}

/// A rollout's turn times are numbers in the file: one past the furthest a chat states (chat.rs `TIME`, which a host's
/// receiving helper holds it to) or past i64 when made milliseconds is no time (the line's own stamp stands), never a
/// panic (`seconds*1000` overflowed) or a value that ends the host's route.
#[test]
fn rollout_turn_times_out_of_range_are_no_times(){
    let stamp="2026-10-20T12:00:00.000Z";
    for seconds in ["9999999999999","9223372036854775807","-9223372036854775808"] {
        let started=line(&format!(r#"{{"timestamp":"{stamp}","type":"event_msg","payload":{{"type":"task_started","turn_id":"t1","started_at":{seconds}}}}}"#));
        assert_eq!(started.started,at(stamp),"started_at {seconds}");
    }
    assert_eq!(super::super::date::bounded(1<<53),Some(1<<53));
    assert_eq!(super::super::date::bounded((1<<53)+1),None);
    assert_eq!(super::super::date::seconds(i64::MAX),None);
}
