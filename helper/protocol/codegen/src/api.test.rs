use super::*;
use std::path::PathBuf;

#[test]
fn enum_text_names_preserve_identity_and_reject_ambiguous_names() {
    let scratch = Scratch::new("enum-text-names");
    let definition = r#"{"name":"example_names","kind":"enum","width":"u8","values":[{"id":0,"name":"read","text":"file.read"},{"id":1,"name":"write","text":"file.write"}]}"#;
    scratch.write("1/type/example_names.json", definition);
    let original = read(&scratch.0.join("1"), 1).unwrap();
    assert_eq!(original.names, vec![("example_names".into(), vec![(0,"read".into(),"file.read".into()),(1,"write".into(),"file.write".into())])]);
    scratch.write("1/type/example_names.json", &definition.replace("file.write", "file.modify"));
    let changed = read(&scratch.0.join("1"), 1).unwrap();
    assert!(check(&original, &changed).is_err());
    for text in ["file.read", ""] {
        scratch.write("1/type/example_names.json", &definition.replace("file.write", text));
        assert!(read(&scratch.0.join("1"), 1).is_err());
    }
}

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../messages/fixtures/example")
}

/// A scratch copy of the example's versions, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let root = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from)
            .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("target")).join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["", "part", "type", "command", "notify"] {
            std::fs::create_dir_all(root.join("1").join(dir)).unwrap();
            for file in names(&example().join("1").join(dir)).unwrap().iter().filter(|f| f.ends_with(".json")) {
                std::fs::copy(example().join("1").join(dir).join(file), root.join("1").join(dir).join(file)).unwrap();
            }
        }
        Scratch(root)
    }

    fn write(&self, path: &str, text: &str) {
        std::fs::create_dir_all(self.0.join(path).parent().unwrap()).unwrap();
        std::fs::write(self.0.join(path), text).unwrap();
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).expect("remove owned scratch versions");
    }
}

/// Parts, commands and notifications in id order whatever their files' names; ids per part (both parts have a 0).
#[test]
fn entries() {
    let api = read(&example().join("1"), 1).unwrap();
    let entry = |part: (u16, &str), id, name: &str, doc: &str, params: Option<&str>, kind: Option<&str>, key: Option<&[&str]>| Entry {
        part: (part.0, part.1.into()), id, name: name.into(), doc: doc.into(), params: params.map(String::from), kind: kind.map(|k| Kind::parse(k).unwrap()),
        key: key.map(|k| k.iter().map(|n| n.to_string()).collect()), calls: Vec::new(), calls_zero: Vec::new(), tickets: Vec::new(), report: false, state: None, once: None,
    };
    let (other, example) = ((3, "other"), (9, "example"));
    assert_eq!(api.parts, vec![
        Part { id: 3, name: "other".into(), doc: "Made up: a second part, numbered below the first.".into() },
        Part { id: 9, name: "example".into(), doc: "Made up: the generator's tests.".into() },
    ]);
    assert_eq!(api.commands, vec![
        entry(other, 0, "ping", "", Some("example_empty"), Some("u64"), None),
        entry(example, 0, "echo", "Answers its params.", Some("example_echo"), Some("example_echo"), Some(&["text", "color"])),
        entry(example, 1, "stop", "No result.", Some("example_empty"), None, Some(&[])),
    ]);
    assert_eq!(api.notifies, vec![
        entry(other, 0, "names", "", None, Some("[string]"), None),
        entry(example, 0, "tick", "", None, Some("example_tick"), None),
        entry(example, 1, "count", "", None, Some("u64"), None),
    ]);
    assert_eq!(api.defs.types.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["example_color", "example_echo", "example_empty", "example_tick"]);
}

/// The shipped directory reads (only the envelope until the parts add theirs).
#[test]
fn shipped() {
    versions(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../messages/api")).unwrap();
}


#[test]
fn object_type_is_explicit_through_every_shape() {
    let scratch = Scratch::new("api-objects");
    for kind in ["object", "object?", "[object]", "[object?]?"] {
        scratch.write("1/type/example_empty.json", &format!(r#"{{"name":"example_empty","kind":"message","fields":[{{"name":"object","type":"{kind}"}}]}}"#));
        read(&scratch.0.join("1"), 1).unwrap();
    }
    for name in ["object", "objects", "pty", "pane", "panes", "parent_object"] {
        for kind in ["u32", "u32?", "[u32]"] {
            scratch.write("1/type/example_empty.json", &format!(r#"{{"name":"example_empty","kind":"message","fields":[{{"name":"{name}","type":"{kind}"}}]}}"#));
            assert!(read(&scratch.0.join("1"), 1).unwrap_err().contains("object"), "{name}: {kind}");
        }
    }
    scratch.write("1/type/example_empty.json", r#"{"name":"example_empty","kind":"message","fields":[{"name":"pane","type":"u16"},{"name":"length","type":"u32"}]}"#);
    read(&scratch.0.join("1"), 1).unwrap();
}

#[test]
fn call_references_are_metadata() {
    let scratch=Scratch::new("api-call-references");
    scratch.write("1/type/example_empty.json",r#"{"name":"example_empty","kind":"message","fields":[{"name":"open","type":"u64"},{"name":"previous","type":"u64?"}]}"#);
    scratch.write("1/notify/example.tick.json",r#"{"id":0,"name":"example.tick","type":"example_empty"}"#);
    let plain=read(&scratch.0.join("1"),1).unwrap();
    let command=r#"{"id":1,"name":"example.stop","doc":"No result.","params":"example_empty","key":[],"calls":["open","previous"]}"#;
    scratch.write("1/command/example.stop.json",command);
    scratch.write("1/notify/example.tick.json",r#"{"id":0,"name":"example.tick","type":"example_empty","calls":["previous"]}"#);
    let marked=read(&scratch.0.join("1"),1).unwrap();
    assert_eq!(marked.commands.last().unwrap().calls,["open","previous"]);
    assert_eq!(marked.notifies.iter().find(|n|n.name=="tick").unwrap().calls,["previous"]);
    // Only the accessor that renumbers them (Command::calls_mut, as Swift's `calls`) reads them.
    let codecs=|api: &Api| rust(api).replace(&crate::calls::rust(api),"");
    assert_eq!(codecs(&plain),codecs(&marked),"call references change no live wire types or codecs");
    check(&plain,&marked).unwrap();
    assert!(check(&marked,&plain).is_err(),"a later version cannot lose call references");
    for calls in ["false",r#"["missing"]"#,r#"["open","open"]"#,r#"["previous","open"]"#] {
        scratch.write("1/command/example.stop.json",&command.replace(r#"["open","previous"]"#,calls));
        assert!(read(&scratch.0.join("1"),1).unwrap_err().contains("calls"));
    }
    scratch.write("1/command/example.stop.json",command);
    scratch.write("1/type/example_empty.json",r#"{"name":"example_empty","kind":"message","fields":[{"name":"open","type":"string"},{"name":"previous","type":"u64?"}]}"#);
    assert!(read(&scratch.0.join("1"),1).unwrap_err().contains("u64"));
}

/// Ticket references (a journal row's lifetime, numbered by the app's journal) are matching metadata like call
/// references: only the walk that renumbers them (Command/Notify::tickets_mut) reads them; a later version may gain them,
/// never lose them; each is a u64 field.
#[test]
fn ticket_references_are_metadata() {
    let scratch = Scratch::new("api-ticket-references");
    scratch.write("1/type/example_empty.json", r#"{"name":"example_empty","kind":"message","fields":[{"name":"ticket","type":"u64"},{"name":"other","type":"u64"}]}"#);
    let entries = |tickets: &str| {
        scratch.write("1/command/example.stop.json", &format!(r#"{{"id":1,"name":"example.stop","doc":"No result.","params":"example_empty"{tickets}}}"#));
        scratch.write("1/notify/example.tick.json", &format!(r#"{{"id":0,"name":"example.tick","type":"example_empty"{tickets}}}"#));
        read(&scratch.0.join("1"), 1)
    };
    let (plain, marked) = (entries("").unwrap(), entries(r#","tickets":["ticket"]"#).unwrap());
    let codecs = |api: &Api| rust(api).replace(&crate::calls::rust(api), "");
    assert_eq!((marked.commands.last().unwrap().tickets.clone(), marked.notifies.iter().find(|n| n.name == "tick").unwrap().tickets.clone(), codecs(&plain) == codecs(&marked),
        check(&plain, &marked).is_ok(), check(&marked, &plain).is_ok()), (vec!["ticket".to_string()], vec!["ticket".to_string()], true, true, false));
    scratch.write("1/type/example_empty.json", r#"{"name":"example_empty","kind":"message","fields":[{"name":"ticket","type":"string"},{"name":"other","type":"u64"}]}"#);
    assert_eq!(entries(r#","tickets":["ticket"]"#).map(|_| ()), Err("command/example.stop.json: ticket reference ticket is u64".into()));
}

/// A command's key (its last-one-wins fields) is matching metadata, no wire: a shipped command may gain one (its
/// captures read as they did, its later calls supersede earlier ones), never lose or change it.
#[test]
fn a_shipped_command_may_gain_a_key_never_lose_or_change_it() {
    let scratch = Scratch::new("api-key");
    let api = |key: &str| {
        scratch.write("1/command/example.echo.json", &format!(r#"{{"id": 0, "name": "example.echo", "doc": "Answers its params.", "params": "example_echo", "result": "example_echo"{key}}}"#));
        read(&scratch.0.join("1"), 1).unwrap()
    };
    let (none, text, both) = (api(""), api(r#", "key": ["text"]"#), api(r#", "key": ["text", "color"]"#));
    assert_eq!([check(&none, &text), check(&text, &none), check(&text, &both)].map(|r| r.is_ok()), [true, false, false]);
}

/// A report (a keyed command the app sends as its UI state changes; replays never wait for it) is matching metadata, no
/// wire: a shipped keyed command may become one, never stop being one, and only a keyed command is one.
#[test]
fn a_shipped_keyed_command_may_become_a_report_never_stop_being_one() {
    let scratch = Scratch::new("api-report");
    let api = |extra: &str| {
        scratch.write("1/command/example.echo.json", &format!(r#"{{"id": 0, "name": "example.echo", "doc": "Answers its params.", "params": "example_echo", "result": "example_echo"{extra}}}"#));
        read(&scratch.0.join("1"), 1)
    };
    let (keyed, report) = (api(r#", "key": ["text"]"#).unwrap(), api(r#", "key": ["text"], "report": true"#).unwrap());
    let codecs = |api: &Api| rust(api).replace(&crate::calls::rust(api), "");
    assert_eq!((check(&keyed, &report).is_ok(), check(&report, &keyed).is_ok(), codecs(&keyed) == codecs(&report)), (true, false, true));
    assert_eq!([api(r#", "report": true"#).map(|_| ()), api(r#", "key": ["text"], "report": 1"#).map(|_| ())],
        [Err("command/example.echo.json: a report is a keyed command".into()), Err("command/example.echo.json: report is a boolean".into())]);
}

/// Each refusal by its message: one file added to the example (an id two objects use names both).
#[test]
fn refusals() {
    let scratch = Scratch::new("api-refusals");
    let empty = r#""params": "example_empty""#;
    for (path, text, error) in [
        ("1/command/example.again.json", format!(r#"{{"id": 1, "name": "example.again", {empty}}}"#), "command id 1 used twice: example.again and example.stop"),
        ("1/notify/example.again.json", r#"{"id": 0, "name": "example.again", "type": "u8"}"#.into(), "notify id 0 used twice: example.again and example.tick"),
        ("1/part/third.json", r#"{"id": 9, "name": "third"}"#.into(), "part id 9 used twice: example and third"),
        ("1/command/example.other.json", format!(r#"{{"id": 7, "name": "example.renamed", {empty}}}"#), "command/example.other.json: a file is named after its object"),
        ("1/frame/a.json", "{}".into(), "frame: neither version.json nor one of part, type, command, notify"),
        ("1/command/nobody.ping.json", format!(r#"{{"id": 0, "name": "nobody.ping", {empty}}}"#), "command/nobody.ping.json: no part nobody"),
        ("1/command/example.json", format!(r#"{{"id": 5, "name": "example", {empty}}}"#), "command/example.json: a name is <part>.<words>"),
        ("1/command/example.Bad.json", format!(r#"{{"id": 5, "name": "example.Bad", {empty}}}"#), "command/example.Bad.json: a name is <part>.<words>"),
        ("1/command/example.bad.json", r#"{"id": 5, "name": "example.bad", "params": "example_color"}"#.into(), "command/example.bad.json: params are a message type"),
        ("1/command/example.bad.json", format!(r#"{{"id": 5, "name": "example.bad", {empty}, "result": "nothing"}}"#), "command/example.bad.json: unknown type"),
        ("1/notify/example.bad.json", r#"{"id": 5, "name": "example.bad", "type": "[frame]"}"#.into(), "notify/example.bad.json: unknown type"),
        ("1/command/example.bad.json", r#"{"id": 5, "name": "example.bad", "params": "example_echo", "key": ["color", "text"]}"#.into(), "command/example.bad.json: a key is a list of its params' fields, each once, in their order"),
        ("1/command/example.bad.json", r#"{"id": 5, "name": "example.bad", "params": "example_echo", "key": ["text", "text"]}"#.into(), "command/example.bad.json: a key is a list of its params' fields, each once, in their order"),
        ("1/command/example.bad.json", r#"{"id": 5, "name": "example.bad", "params": "example_echo", "key": ["nothing"]}"#.into(), "command/example.bad.json: a key is a list of its params' fields, each once, in their order"),
        ("1/part/two_words.json", r#"{"id": 4, "name": "two_words"}"#.into(), "part/two_words.json: a part's name is one word"),
        ("1/type/command.json", r#"{"name": "command", "kind": "message", "fields": []}"#.into(), "type/command.json: command is the outputs' own name"),
    ] {
        scratch.write(path, &text);
        assert_eq!(versions(&scratch.0).map(|_| ()), Err(format!("version 1: {error}")), "{path}");
        std::fs::remove_file(scratch.0.join(path)).unwrap();
        let _ = std::fs::remove_dir(scratch.0.join("1/frame"));
    }
    scratch.write("1/command/example.queue.add.json", &format!(r#"{{"id": 5, "name": "example.queue.add", {empty}}}"#));
    assert_eq!(versions(&scratch.0).map(|v| v[0].commands.iter().map(|c| c.name.clone()).collect::<Vec<_>>()), Ok(vec!["ping".into(), "echo".into(), "stop".into(), "queue.add".into()]));
    scratch.write("1/command/example.queue_add.json", &format!(r#"{{"id": 6, "name": "example.queue_add", {empty}}}"#));
    assert_eq!(versions(&scratch.0).map(|_| ()), Err("version 1: command example.queue.add and example.queue_add: one name in the outputs".into()));
    std::fs::remove_file(scratch.0.join("1/command/example.queue_add.json")).unwrap();
    std::fs::remove_file(scratch.0.join("1/command/example.queue.add.json")).unwrap();
    scratch.write("1/version.json", r#"{"version": 1, "types": []}"#);
    assert_eq!(versions(&scratch.0).map(|_| ()), Err("version 1: version.json: types: only version and doc (objects go one file each)".into()));
}

/// A next version only appends: the same objects (and more) read; one removed or changed is refused.
#[test]
fn append_only() {
    let scratch = Scratch::new("api-append");
    let copy = |from: &str, to: &str| {
        for dir in ["", "part", "type", "command", "notify"] {
            std::fs::create_dir_all(scratch.0.join(to).join(dir)).unwrap();
            for file in names(&scratch.0.join(from).join(dir)).unwrap().iter().filter(|f| f.ends_with(".json")) {
                std::fs::copy(scratch.0.join(from).join(dir).join(file), scratch.0.join(to).join(dir).join(file)).unwrap();
            }
        }
        scratch.write(&format!("{to}/version.json"), r#"{"version": 2}"#);
    };
    copy("1", "2");
    scratch.write("2/command/example.more.json", r#"{"id": 2, "name": "example.more", "params": "example_empty"}"#);
    assert_eq!(versions(&scratch.0).map(|v| v.len()), Ok(2));
    for (path, text, error) in [
        ("2/command/example.stop.json", None, "command example.stop: removed or changed"),
        ("2/command/example.stop.json", Some(r#"{"id": 1, "name": "example.stop", "params": "example_empty", "result": "u8"}"#), "command example.stop: removed or changed"),
        ("2/command/example.stop.json", Some(r#"{"id": 1, "name": "example.stop", "params": "example_empty"}"#), "command example.stop: removed or changed"),
        ("2/notify/example.count.json", Some(r#"{"id": 2, "name": "example.count", "type": "u64"}"#), "notify example.count: removed or changed"),
        ("2/part/other.json", Some(r#"{"id": 4, "name": "other"}"#), "part other: removed or changed"),
    ] {
        let kept = std::fs::read(scratch.0.join(path)).unwrap();
        match text {
            Some(text) => scratch.write(path, text),
            None => std::fs::remove_file(scratch.0.join(path)).unwrap(),
        }
        assert_eq!(versions(&scratch.0).map(|_| ()), Err(format!("version 2: {error}")), "{path}");
        std::fs::write(scratch.0.join(path), kept).unwrap();
    }
}

/// Within a version as between versions (`grows`): the same objects and more pass; a changed one is refused, by its
/// version.

/// A declared call field may reserve zero for absence. This changes only renumbering metadata, cannot be lost,
/// and cannot name a field that is not a call reference.
#[test]
fn call_sentinels_are_declared_per_reference() {
    let scratch = Scratch::new("api-call-sentinels");
    scratch.write("1/type/example_empty.json", r#"{"name":"example_empty","kind":"message","fields":[{"name":"open","type":"u64"},{"name":"previous","type":"u64?"}]}"#);
    let command = r#"{"id":1,"name":"example.stop","params":"example_empty","calls":["open","previous"]}"#;
    scratch.write("1/command/example.stop.json", command);
    let plain = read(&scratch.0.join("1"), 1).unwrap();
    let marked = command.replace(r#""calls":["open","previous"]"#, r#""calls":["open","previous"],"calls_zero":["previous"]"#);
    scratch.write("1/command/example.stop.json", &marked);
    let marked = read(&scratch.0.join("1"), 1).unwrap();
    let codecs = |api: &Api| rust(api).replace(&crate::calls::rust(api), "");
    assert_eq!(codecs(&plain), codecs(&marked));
    check(&plain, &marked).unwrap();
    assert!(check(&marked, &plain).is_err());
    for zero in ["false", r#"["missing"]"#, r#"["open","open"]"#, r#"["previous","open"]"#] {
        scratch.write("1/command/example.stop.json", &command.replace(r#""calls":["open","previous"]"#, &format!(r#""calls":["open","previous"],"calls_zero":{zero}"#)));
        assert!(read(&scratch.0.join("1"), 1).unwrap_err().contains("calls_zero"));
    }
    scratch.write("1/command/example.stop.json", r#"{"id":1,"name":"example.stop","params":"example_empty","calls":["open"],"calls_zero":["previous"]}"#);
    assert!(read(&scratch.0.join("1"), 1).unwrap_err().contains("calls_zero"));
}


/// Matching and privacy metadata do not change codecs; future append-only validation keeps their contracts.
#[test]
fn metadata_changes_preserve_codecs_and_reject_contract_loss() {
    let root = Scratch::new("api-metadata");
    let old = read(&root.0.join("1"), 1).unwrap();
    let mut new = read(&root.0.join("1"), 1).unwrap();
    let tick = new.notifies.iter_mut().find(|n| n.name == "tick").unwrap();
    tick.state = Some(vec!["at".into()]);
    check(&old, &new).unwrap();
    assert!(check(&new, &old).is_err());
    assert_eq!(swift(&old, "Api"), swift(&new, "Api"));
    root.write("1/type/example_said.json", r#"{"name":"example_said","kind":"union","variants":[{"id":0,"name":"short"},{"id":1,"name":"long"}]}"#);
    root.write("1/type/example_word.json", r#"{"name":"example_word","kind":"message","fields":[{"name":"who","type":"u32"},{"name":"what","type":"example_said"}]}"#);
    root.write("1/notify/example.word.json", r#"{"id":2,"name":"example.word","type":"example_word"}"#);
    let old = read(&root.0.join("1"), 1).unwrap();
    let mut new = read(&root.0.join("1"), 1).unwrap();
    new.notifies.iter_mut().find(|n| n.name == "word").unwrap().once = Some(vec!["who".into(), "what".into()]);
    if let crate::model::Body::Union(v) = &mut new.defs.types.iter_mut().find(|t| t.name == "example_said").unwrap().body { v[0].limit = Some(10000); }
    check(&old, &new).unwrap();
    assert!(check(&new, &old).is_err());
    assert_eq!(swift(&old, "Api"), swift(&new, "Api"));
    let mut new = read(&root.0.join("1"), 1).unwrap();
    let mut old = read(&root.0.join("1"), 1).unwrap();
    if let crate::model::Body::Message(f) = &mut old.defs.types.iter_mut().find(|t| t.name == "example_word").unwrap().body { f[0].secret = true; }
    check(&old, &new).unwrap();
    assert_eq!(swift(&old, "Api"), swift(&new, "Api"));
    new.notifies.iter_mut().find(|n| n.name == "tick").unwrap().state = Some(vec!["nothing".into()]);
    // The loader validates field names independently of the version checker.
    root.write("1/notify/example.tick.json", r#"{"id":0,"name":"example.tick","type":"example_tick","state":["nothing"]}"#);
    assert!(read(&root.0.join("1"), 1).is_err());
}
