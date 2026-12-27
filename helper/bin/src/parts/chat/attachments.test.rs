//! Attachments in harness transcripts: what history shows of a user message's images and stored files.
use crate::parts::chat::{claude, pi};
use json::Json;
use messages::api::{ChatContent, ChatContentFile, ChatKind};
use std::path::Path;

/// Upstream core/api/attachment.test.rs: placeholders_before_the_text_stand_for_as_many_images.
#[test]
fn placeholders_before_the_text_stand_for_as_many_images() {
    use super::typed;
    let one=[None];
    let two=[None,None];
    for root in [None,Some(Path::new("/home/user/.dispatch/attachments"))] {
        assert_eq!(typed(root,"[Image #1] [Image #2]Describe these",&two).0,"Describe these");
        assert_eq!(typed(root,"[Image #12] [Image #13] Describe",&two).0,"Describe");
        assert_eq!(typed(root,"[Image #3]",&one),(String::new(),vec![ChatContent::File(ChatContentFile{image:true,path:None,name:None})]));
        assert_eq!(typed(root,"[Image #1] [Image #2] x",&one).0,"[Image #2] x");
        assert_eq!(typed(root,"[Image #1] hi",&[]).0,"[Image #1] hi");
        assert_eq!(typed(root,"look at [Image #1]",&one).0,"look at [Image #1]");
        assert_eq!(typed(root,"[Image #] x",&one).0,"[Image #] x");
        assert_eq!(typed(root,"  plain",&[]).0,"  plain");
    }
}

/// Claude Code 2.1.355 names a pasted image's file in a hidden entry after the message, of the same prompt.
#[test]
fn claude_images_take_the_stored_paths_named_after_their_message() {
    let root = Path::new("/home/user/.dispatch/attachments");
    let session = "00000000-0000-4000-8000-000000000000";
    let stored = |name: &str| format!("{}/0123456789abcdef0123456789abcdef/{name}", root.display());
    let shown = |prompt: &str, sources: &[String]| {
        let image = r#"{"type":"image","source":{"type":"base64","media_type":"image/png","data":"private"}}"#;
        let user = format!(r#"{{"type":"user","uuid":"u","parentUuid":null,"promptId":"p","sessionId":"{session}","message":{{"role":"user","content":[{{"type":"text","text":"[Image #1] [Image #2] Compare"}},{image},{image}]}}}}"#);
        let named = sources.iter().map(|path| format!(r#"{{"type":"text","text":"[Image: source: {path}]"}}"#)).collect::<Vec<_>>().join(",");
        let meta = format!(r#"{{"type":"user","isMeta":true,"uuid":"m","parentUuid":"u","promptId":"{prompt}","sessionId":"{session}","message":{{"role":"user","content":[{named}]}}}}"#);
        let page = claude::Parser::new(session, root).page([(0, user.as_bytes()), (1, meta.as_bytes())], None).unwrap();
        let users = page.items.into_iter().filter(|(_, item)| item.record.kind == ChatKind::USER).map(|(_, item)| item.record).collect::<Vec<_>>();
        assert_eq!(users.len(), 1, "the hidden entry is no message");
        assert_eq!(users[0].text, "Compare");
        users[0].content.iter().map(|content| match content {
            ChatContent::File(file) => (file.image, file.path.clone().map(|path| String::from_utf8(path).unwrap()), file.name.clone()),
            _ => panic!("not a file"),
        }).collect::<Vec<_>>()
    };
    let (one, two, none) = (stored("one.png"), stored("two.png"), (true, None, None));
    assert_eq!(shown("p", &[one.clone(), two.clone()]),
        [(true, Some(one.clone()), Some("one.png".into())), (true, Some(two.clone()), Some("two.png".into()))]);
    assert_eq!(shown("p", &["/etc/private.png".into(), two.clone()]), [none.clone(), (true, Some(two.clone()), Some("two.png".into()))],
        "a file Dispatch did not store is never named");
    assert_eq!(shown("p", &[one.clone()]), [none.clone(), none.clone()], "which image it names is unknown");
    assert_eq!(shown("other", &[one, two]), [none.clone(), none], "another prompt's");
}

/// A harness's user message as history shows it, whichever harness wrote it: the native images (which keep only their
/// data) and the stored path lines Dispatch sent become attachment blocks, images first; the text keeps neither, and
/// an image alone is still a user message, with no text.
#[test]
fn transcript_images_and_stored_paths_become_attachment_blocks() {
    let root = Path::new("/home/user/.dispatch/attachments");
    let path = format!("{}/0123456789abcdef0123456789abcdef/notes.txt", root.display());
    let image = r#"{"type":"image","data":"private"}"#;
    let user = |items: Vec<chat::Item>| items.into_iter().filter(|i| i.record.kind == ChatKind::USER).map(|i| (i.record.text, i.record.content)).collect::<Vec<_>>();
    let pi = |content: &str| {
        let session = r#"{"type":"session","version":3,"id":"s"}"#;
        let line = format!(r#"{{"type":"message","id":"u","parentId":null,"message":{{"role":"user","content":{content}}}}}"#);
        let mut reader = pi::Reader::new("s", root);
        user([session, &line].iter().flat_map(|line| reader.parse(&Json::parse(line).unwrap(), &mut |_| {})).collect())
    };
    let claude = |content: &str| {
        let session = "00000000-0000-4000-8000-000000000000";
        let line = format!(r#"{{"type":"user","uuid":"u","parentUuid":null,"sessionId":"{session}","message":{{"role":"user","content":{content}}}}}"#);
        user(claude::Parser::new(session, root).page([(0, line.as_bytes())], None).unwrap().items.into_iter().map(|(_, item)| item).collect())
    };
    let typed = Json::Text(format!("Describe these\n\n{path}")).write();
    let file = |image: bool, path: Option<&str>, name: Option<&str>| ChatContent::File(ChatContentFile {
        image, path: path.map(|p| p.as_bytes().to_vec()), name: name.map(str::to_owned) });
    let both = vec![("Describe these".to_string(), vec![file(true, None, None), file(false, Some(&path), Some("notes.txt"))])];
    let alone = vec![(String::new(), vec![file(true, None, None)])];
    let plain = vec![("hello".to_string(), Vec::new())];
    for parse in [&pi as &dyn Fn(&str) -> Vec<(String, Vec<ChatContent>)>, &claude] {
        assert_eq!(
            (parse(&format!(r#"[{{"type":"text","text":{typed}}},{image}]"#)), parse(&format!("[{image}]")), parse(r#""hello""#)),
            (both.clone(), alone.clone(), plain.clone()));
    }
    // Claude Code 2.1.352 given "Describe these", an empty line, then an image's and a file's path lines: the image
    // becomes `[Image #1]` before the text, and the empty line goes with its path line.
    let pasted = Json::Text(format!("[Image #1] Describe these\n{path}")).write();
    assert_eq!(claude(&format!(r#"[{{"type":"text","text":{pasted}}},{image}]"#)), both);
    // Without a native image, a path line right after the text stays text: it was typed.
    let typed_path = format!("Describe these\n{path}");
    assert_eq!(claude(&Json::Text(typed_path.clone()).write()), vec![(typed_path, Vec::new())]);
}
