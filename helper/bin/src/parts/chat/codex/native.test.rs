use super::Questions;
use codegen::json::Json;

fn form(questions: &[(&str, &str)]) -> Json {
    let rows = questions.iter().map(|(id, text)| format!(
        r#"{{"id":"{id}","header":"Pick","question":"{text}","isOther":true,"isSecret":false,"options":null}}"#)).collect::<Vec<_>>();
    Json::parse(format!(r#"{{"threadId":"thread-a","turnId":"turn-a","itemId":"item-a","questions":[{}]}}"#, rows.join(",")).as_str()).unwrap()
}

#[test]
fn a_form_with_distinct_questions_is_read() {
    let form = Questions::form(&form(&[("q1", "Which colour?"), ("q2", "Which shape?")]), "n:1", 3).unwrap();
    assert_eq!(form.questions.iter().map(|q| q.text.as_str()).collect::<Vec<_>>(), ["Which colour?", "Which shape?"]);
}

#[test]
fn a_form_may_repeat_text_but_must_have_distinct_ids() {
    assert!(Questions::form(&form(&[("q1", "Which colour?"), ("q2", "Which colour?")]), "n:1", 3).is_some());
    assert!(Questions::form(&form(&[("q1", "Which colour?"), ("q1", "Which shape?")]), "n:1", 3).is_none());
}

#[test]
fn an_optional_form_with_repeated_titles_uses_positional_ids() {
    let params = Json::parse(r#"{"threadId":"thread-a","turnId":"turn-a","item":{"type":"agentMessage","id":"item-7","questions":[{"title":"Same?"},{"title":"Same?"}]}}"#).unwrap();
    assert_eq!(Questions::optional(&params).unwrap().questions.iter().map(|q| q.id.as_str()).collect::<Vec<_>>(), ["0", "1"]);
    let params = Json::parse(r#"{"threadId":"thread-a","turnId":"turn-a","item":{"type":"agentMessage","id":"item-7","questions":[{"title":"One?"},{"title":"Two?"}]}}"#).unwrap();
    assert_eq!(Questions::optional(&params).unwrap().questions.len(), 2);
}
