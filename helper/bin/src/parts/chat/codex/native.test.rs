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
fn a_form_that_repeats_a_question_text_is_refused() {
    // The Mac keyed questions by text; two questions with one text crashed it.
    assert!(Questions::form(&form(&[("q1", "Which colour?"), ("q2", "Which colour?")]), "n:1", 3).is_none());
    assert!(Questions::form(&form(&[("q1", "Which colour?"), ("q1", "Which shape?")]), "n:1", 3).is_none());
}

#[test]
fn an_optional_form_that_repeats_a_title_is_refused() {
    let params = Json::parse(r#"{"threadId":"thread-a","turnId":"turn-a","item":{"type":"agentMessage","id":"item-7","questions":[{"title":"Same?"},{"title":"Same?"}]}}"#).unwrap();
    assert!(Questions::optional(&params).is_none());
    let params = Json::parse(r#"{"threadId":"thread-a","turnId":"turn-a","item":{"type":"agentMessage","id":"item-7","questions":[{"title":"One?"},{"title":"Two?"}]}}"#).unwrap();
    assert_eq!(Questions::optional(&params).unwrap().questions.len(), 2);
}
