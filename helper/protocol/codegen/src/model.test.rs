use super::*;

#[test]
fn staging_limits() {
    assert_eq!(base().staging(),Ok(None));
    let text=file(1,"",r#", {"name":"upload","kind":"message","fields":[{"name":"data","type":"bytes?","bounds":{"type":{"max":4096,"because":"fixture raw cap"}}},{"name":"path","type":"string?","bounds":{"type":{"max":4,"because":"fixture metadata cap"}}}]}"#,
        r#", "methods":[{"id":1,"name":"files.write","params":"upload","class":"files","body":true}]"#);
    for kind in ["string?","bytes?"] {
        let d=read(&text.replace("\"path\",\"type\":\"string?\"",&format!("\"path\",\"type\":\"{kind}\"")),1).unwrap();
        assert_eq!(d.staging(),Ok(Some((4096,10))));
    }
    let d=read(&text,1).unwrap();
    let mut d=d;
    let Body::Message(fields)=&mut d.types.iter_mut().find(|t|t.name=="upload").unwrap().body else { unreachable!() };
    fields[1].kind=Kind::List(Box::new(fields[1].kind.clone()));
    assert_eq!(d.staging(),Err("files.write: upload metadata has no finite encoded maximum".into()));
}

#[test]
fn field_limits() {
    let field=|kind:&str,max:&str,reason:&str,tail:&str| file(1,&format!(r#"{{"id":1,"name":"a","class":"c","fields":[{{"name":"x","type":"{kind}","bounds":{{"type":{{"max":{max},"because":"{reason}"}}}}{tail}}}]}}"#),"","");
    for kind in ["string","bytes","string?","bytes?","[string]","[bytes]?"] {
        assert_eq!(read(&field(kind,"0","empty leaf only",""),1).map(|_|()),Ok(()));
        let d=read(&field(kind,"0","empty leaf only",""),1).unwrap();
        assert_eq!(d.fields(&d.frames[0])[0].kind.text(),kind);
    }
    for (kind,max,reason,tail,error) in [
        ("string","-1","budget","","a.x: max is a nonnegative integer"),
        ("string","8"," ","","a.x: a bound declares why its byte maximum is correct"),
        ("u64","8","budget","","a.x: a byte bound belongs to string/bytes leaves"),
        ("string","2","budget",r#", "default":"abc", "because":"prior text""#,"a.x: default exceeds its byte bound"),
    ] {
        assert_eq!(read(&field(kind,max,reason,tail),1).map(|_|()),Err(error.into()));
    }
    let old=read(&field("string","8","budget",""),1).unwrap();
    let mut next=old.clone();
    let changed=read(&field("string","16","budget",""),1).unwrap();
    next.frames=changed.frames;
    assert_eq!(check(&old,&next),Err("a: changed (only appending fields is allowed)".into()));
}

#[test]
fn only_empty_lists_at_the_end_are_omitted() {
    let file=|tail:&str|file(1,&format!(r#"{{"id":1,"name":"a","class":"c","fields":[{{"name":"x","type":"u8"}}{tail}]}}"#),"","");
    let list=r#", {"name":"y","type":"[string]","default":[],"because":"none before","omitted":true}"#;
    assert!(read(&file(list),1).unwrap().frames[0].name=="a");
    for (tail,error) in [
        (format!(r#"{list}, {{"name":"z","type":"u8?"}}"#),"a.z: y is omitted when empty, so what follows it is too"),
        (r#", {"name":"y","type":"u8?","omitted":true}"#.into(),"a.y: only a list whose default is empty can be omitted"),
        (r#", {"name":"y","type":"[string]","omitted":true}"#.into(),"a.y: only a list whose default is empty can be omitted"),
    ] { assert_eq!(read(&file(&tail),1).map(|_|()),Err(error.into())); }
}

#[test]
fn bounded_shapes() {
    assert_eq!(bounded(&base()),Ok(()));
    let cases=[
        (file(1,r#"{"id":1,"name":"a","class":"c","fields":[{"name":"x","type":"[string]?"}]}"#,"",""),"a.x: missing byte bound"),
        (file(1,"",r#", {"name":"u","kind":"union","variants":[{"id":0,"name":"data","type":"bytes"}]}"#,""),"u.data: missing byte bound"),
        (file(1,"","",r#", "methods":[{"id":1,"name":"files.text","params":"h","class":"files","result":"string"}]"#),"files.text.result: missing byte bound"),
        (file(1,"","",r#", "methods":[{"id":1,"name":"files.text","params":"h","class":"files","slot":"string?"}]"#),"files.text.slot: missing byte bound"),
    ];
    for (text,error) in cases { assert_eq!(bounded(&read(&text,1).unwrap()),Err(error.into())); }
    let text=file(1,"",r#", {"name":"u","kind":"union","variants":[{"id":0,"name":"data","type":"bytes","bounds":{"type":{"max":4,"because":"fixture budget"}}}]}"#,
        r#", "methods":[{"id":1,"name":"files.text","params":"h","class":"files","result":"string","slot":"string?","bounds":{"result":{"max":8,"because":"fixture result budget"},"slot":{"max":8,"because":"fixture slot budget"}}}]"#);
    let d=read(&text,1).unwrap();
    assert_eq!(bounded(&d),Ok(()));
    assert_eq!(d.methods.iter().map(|m|(m.result.as_ref().unwrap().bound().map(|b|b.bytes),m.slot.as_ref().unwrap().bound().map(|b|b.bytes))).collect::<Vec<_>>(),vec![(Some(8),Some(8))]);
}

#[test]
fn header_graph() {
    let mut d=base();
    let field=|name:&str,kind| Field { name:name.into(),kind,id:false,secret:false,clock:false,bits:None,universe:None,default:None,because:String::new(),omitted:false,doc:String::new() };
    let Body::Message(fields)=&mut d.types[0].body else { unreachable!() };
    fields.push(field("items",Kind::List(Box::new(Kind::Named("r".into())))));
    d.types.push(Type { name:"r".into(),doc:String::new(),body:Body::Message(vec![
        field("back",Kind::List(Box::new(Kind::Named("h".into())))),
        field("pair",Kind::Optional(Box::new(Kind::Named("p".into())))),
    ]) });
    let Body::Struct(fields)=&mut d.types.iter_mut().find(|t|t.name=="p").unwrap().body else { unreachable!() };
    fields.push(field("choice",Kind::Named("e".into())));
    assert_eq!(d.headers(),["e","h","p","r"].into_iter().collect());
}

/// A version file: one class covering every frame type, the given frames and types, a method if asked.
fn file(version: u32, frames: &str, types: &str, extra: &str) -> String {
    format!(
        r#"{{"version": {version}, "classes": [{{"name": "c", "first": 1, "last": 255, "header": "h"}}], "queues": [{{"queue": 2, "first": 1, "last": 255}}],
            "frames": [{frames}], "types": [{{"name": "h", "kind": "message", "fields": [{{"name": "object", "type": "u64"}}]}}{types}]{extra}}}"#
    )
}

const BASE: &str = r#"{"id": 1, "name": "a", "class": "c", "fields": [{"name": "x", "type": "u8"}, {"name": "y", "type": "p"}]}"#;
const TYPES: &str = r#", {"name": "p", "kind": "struct", "fields": [{"name": "w", "type": "u16"}]},
    {"name": "e", "kind": "enum", "width": "u8", "values": [{"id": 0, "name": "one"}, {"id": 1, "name": "two"}]},
    {"name": "f", "kind": "flags", "bits": [{"bit": 0, "name": "on"}]},
    {"name": "u", "kind": "union", "variants": [{"id": 0, "name": "empty"}]}"#;

fn base() -> Definitions {
    read(&file(1, BASE, TYPES, ""), 1).unwrap()
}

/// Each file's own rules, each refusal by its message.
#[test]
fn rules() {
    let method = |m: &str| format!(r#", "methods": [{m}]"#);
    let bad = [
        (file(1, BASE, "", ""), "a.y: unknown type"),
        (file(1, r#"{"id": 1, "name": "a", "class": "c", "fields": [{"name": "x", "type": "[u8]"}]}"#, "", ""), "a.x: unknown type"),
        (file(1, r#"{"id": 0, "name": "a", "class": "c", "fields": []}"#, "", ""), "a: id outside its class"),
        (file(1, r#"{"id": 1, "name": "a", "class": "d", "fields": []}"#, "", ""), "a: unknown class"),
        (file(1, r#"{"id": 1, "name": "a", "class": "c", "fields": []}, {"id": 1, "name": "b", "class": "c", "fields": []}"#, "", ""), "a frame id used twice"),
        (file(1, r#"{"id": 1, "name": "h", "class": "c", "fields": []}"#, "", ""), "a type or frame name used twice"),
        (file(1, r#"{"id": 1, "name": "a", "class": "c", "fields": [{"name": "Bad", "type": "u8"}]}"#, "", ""), "a.Bad: bad or repeated field name"),
        (file(1, "", r#", {"name": "s", "kind": "struct", "fields": [{"name": "t", "type": "string"}]}"#, ""), "s: a struct holds fixed-width fields only, at least one"),
        (file(1, "", r#", {"name": "s", "kind": "message", "fields": [{"name": "t", "type": "s?"}]}"#, ""), "s: holds itself other than through a list"),
        (file(1, "", r#", {"name": "s", "kind": "union", "variants": [{"id": 0, "name": "x", "type": "s"}]}"#, ""), "s: holds itself other than through a list"),
        (file(1, "", r#", {"name": "e", "kind": "enum", "width": "u8", "values": [{"id": 300, "name": "x"}]}"#, ""), "e: id must be 0..255"),
        (file(1, "", r#", {"name": "e", "kind": "enum", "width": "u8", "values": [{"id": 1, "name": "x"}, {"id": 1, "name": "y"}]}"#, ""), "e: a value used twice"),
        (file(1, "", r#", {"name": "u", "kind": "union", "variants": [{"id": 1, "name": "x"}, {"id": 1, "name": "y"}]}"#, ""), "u: a tag used twice"),
        (file(1, "", "", &method(r#"{"id": 1, "name": "files.read", "params": "h", "class": "nowhere"}"#)), "files.read: unknown class nowhere"),
        (file(1, "", "", &method(r#"{"id": 1, "name": "files.read", "params": "h", "class": "input", "writes": true}"#)), "files.read: the subject names a param (and a method that writes to a terminal has one)"),
        (file(1, "", "", &method(r#"{"id": 1, "name": "files..read", "params": "h", "class": "input"}"#)), "files..read: bad name or id 0"),
        (file(1, r#"{"id": 1, "name": "frame", "class": "c", "fields": []}"#, "", ""), "frame: bad frame name"),
        (file(1, "", r#", {"name": "header", "kind": "message", "fields": []}"#, ""), "header: bad type name"),
        (file(1, "", r#", {"name": "payload", "kind": "message", "fields": []}"#, ""), "payload: bad type name"),
        (file(1, "", r#", {"name": "frames", "kind": "message", "fields": []}"#, ""), "frames: bad type name"),
        (file(1, "", r#", {"name": "e", "kind": "enum", "width": "u8", "values": [{"id": 1, "name": "a_b"}, {"id": 2, "name": "aB"}]}"#, ""), "e: a value name used twice"),
        (file(1, "", "", &method(r#"{"id": 1, "name": "files.read", "params": "h", "class": "input"}, {"id": 2, "name": "files_read", "params": "h", "class": "input"}"#)), "a method name used twice"),
        (file(1, "", "", &method(r#"{"id": 1, "name": "files", "params": "h", "class": "input", "outputs": [{"id": 0, "name": "o", "type": "u8"}]}, {"id": 2, "name": "files.output", "params": "h", "class": "input"}"#)), "a method name used twice"),
        (file(1, BASE, TYPES, "").replace(r#""header": "h""#, r#""header": "h", "count": "nope""#), "c: its count is a u64 field of its header"),
        (file(1, BASE, TYPES, "").replace(r#""header": "h""#, r#""header": "h", "count": "object""#), "a: a frame of a counted class holds its items first (a list, or bytes)"),
        (file(1, r#"{"id": 1, "name": "a", "class": "c", "fields": [{"name": "x", "type": "u8", "default": 300, "because": "b"}]}"#, "", ""), "a.x: a default that is not one of its values (an optional has none: absent is none)"),
        (file(1, r#"{"id": 1, "name": "a", "class": "c", "fields": [{"name": "x", "type": "u8", "default": 3}]}"#, "", ""), "a.x: a default says why it behaves as before (because)"),
        (file(1, r#"{"id": 1, "name": "a", "class": "c", "fields": [{"name": "x", "type": "ranges"}]}"#, "", ""), "a.x: a ranges field names its universe: a number, or an earlier unsigned integer field"),
        (file(1, r#"{"id": 1, "name": "a", "class": "c", "fields": [{"name": "x", "type": "ranges", "universe": "n"}, {"name": "n", "type": "u64"}]}"#, "", ""), "a.x: a ranges field names its universe: a number, or an earlier unsigned integer field"),
        (file(1, r#"{"id": 1, "name": "a", "class": "c", "fields": [{"name": "x", "type": "[ranges]", "universe": 4}]}"#, "", ""), "a.x: only a ranges field has a universe"),
        (file(1, r#"{"id": 1, "name": "a", "class": "c", "fields": [{"name": "x", "type": "i32", "bits": 20}]}"#, "", ""), "a.x: bits are for unsigned integers, fewer than their type's"),
        (file(1, r#"{"id": 1, "name": "a", "class": "c", "fields": [{"name": "x", "type": "u16", "bits": 16}]}"#, "", ""), "a.x: bits are for unsigned integers, fewer than their type's"),
        (r#"{"version": 1, "classes": [{"name": "c", "first": 1, "last": 200}]}"#.to_string(), "classes must cover frame types 1..255 once each"),
        (file(1, "", "", "").replace(r#""last": 255}]"#, r#""last": 200}]"#), "queues must cover frame types 1..255 once each"),
    ];
    for (text, error) in bad {
        assert_eq!(read(&text, 1).map(|_| ()), Err(error.to_string()), "{text}");
    }
    // A list breaks a cycle; inline variant fields become their own message, right after the union.
    let ok = file(1, "", r#", {"name": "t", "kind": "union", "variants": [{"id": 0, "name": "leaf", "fields": [{"name": "v", "type": "u8"}]}, {"id": 1, "name": "more", "type": "[t]"}]}"#, "");
    let d = read(&ok, 1).unwrap();
    assert_eq!(d.types.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["h", "t", "t_leaf"]);
    assert_eq!(base().fields(&base().frames[0]).iter().map(|f| f.kind.text()).collect::<Vec<_>>(), ["u8", "p"]);
}

/// The append-only rule: what a version defined stays, with its numbers, names and kinds; only appending.
#[test]
fn append_only() {
    let next = |frames: &str, types: &str| read(&file(2, frames, types, ""), 2).unwrap();
    let grown = r#"{"id": 1, "name": "a", "class": "c", "fields": [{"name": "x", "type": "u8"}, {"name": "y", "type": "p"}, {"name": "z", "type": "string", "default": "x", "because": "x is what it did"}]}"#;
    let types_grown = r#", {"name": "p", "kind": "struct", "fields": [{"name": "w", "type": "u16"}, {"name": "v", "type": "u8", "default": 7, "because": "7 is what it did"}]},
        {"name": "e", "kind": "enum", "width": "u8", "values": [{"id": 0, "name": "one"}, {"id": 1, "name": "two"}, {"id": 2, "name": "three"}]},
        {"name": "f", "kind": "flags", "bits": [{"bit": 0, "name": "on"}, {"bit": 1, "name": "up"}]},
        {"name": "u", "kind": "union", "variants": [{"id": 0, "name": "empty"}, {"id": 1, "name": "some", "type": "u8"}]}"#;
    assert_eq!(check(&base(), &next(&format!("{grown}, {}", r#"{"id": 2, "name": "b", "class": "c", "fields": []}"#), types_grown)), Ok(()));
    let cases = [
        (grown.replace(r#", "default": "x", "because": "x is what it did""#, ""), TYPES.to_string(), "a.z: a field a version appends declares its default (or is optional), and why it behaves as before"),
        (BASE.replace(r#""id": 1"#, r#""id": 2"#), TYPES.to_string(), "a: changed (only appending fields is allowed)"),
        (BASE.replace(r#""type": "u8""#, r#""type": "u16""#), TYPES.to_string(), "a: changed (only appending fields is allowed)"),
        (r#"{"id": 1, "name": "a", "class": "c", "fields": [{"name": "y", "type": "p"}, {"name": "x", "type": "u8"}]}"#.into(), TYPES.into(), "a: changed (only appending fields is allowed)"),
        (r#"{"id": 1, "name": "a", "class": "c", "fields": [{"name": "x", "type": "u8"}]}"#.into(), TYPES.into(), "a: changed (only appending fields is allowed)"),
        (r#"{"id": 2, "name": "b", "class": "c", "fields": []}"#.into(), TYPES.into(), "a was removed"),
        (BASE.into(), TYPES.replace(r#""name": "two""#, r#""name": "deux""#), "e: changed (only appending is allowed)"),
        (BASE.into(), TYPES.replace(r#""width": "u8""#, r#""width": "u16""#), "e: changed (only appending is allowed)"),
        (BASE.into(), TYPES.replace(r#""name": "on""#, r#""name": "off""#), "f: changed (only appending is allowed)"),
        (BASE.into(), TYPES.replace(r#""kind": "struct""#, r#""kind": "message""#), "p: changed (only appending is allowed)"),
        (BASE.into(), TYPES.replace(r#""name": "empty""#, r#""name": "nothing""#), "u: changed (only appending is allowed)"),
    ];
    for (frames, types, error) in cases {
        assert_eq!(check(&base(), &next(&frames, &types)), Err(error.to_string()), "{frames} {types}");
    }
    let method = |m: &str| read(&file(1, BASE, TYPES, &format!(r#", "methods": [{m}]"#)), 1).unwrap();
    let old = method(r#"{"id": 1, "name": "files.read", "params": "h", "class": "files", "result": "u64", "outputs": [{"id": 0, "name": "data", "type": "bytes"}]}"#);
    let grown = method(r#"{"id": 1, "name": "files.read", "params": "h", "class": "files", "result": "u64", "outputs": [{"id": 0, "name": "data", "type": "bytes"}, {"id": 1, "name": "more", "type": "u8"}]}"#);
    let marked = method(r#"{"id": 1, "name": "files.read", "params": "h", "class": "files", "result": "u64", "poll": true, "outputs": [{"id": 0, "name": "data", "type": "bytes"}]}"#);
    assert_eq!((check(&old, &grown), check(&old, &marked)), (Ok(()), Err("files.read: changed (it may only gain outputs)".to_string())));
}

/// The protocol's definitions load, each version checked against the one before.
#[test]
fn method_marks() {
    let method = |mark: &str| read(&file(1, "", "", &format!(r#", "methods":[{{"id":1,"name":"query","params":"h","class":"input","subject":"object","result":"u64","slot":"u64"{mark}}}]"#)),1).unwrap();
    let old = method("");
    assert_eq!(old.methods[0].marks.as_slice(), [false;5]);
    for (i, mark) in ["writes","subscription","poll","body","state"].iter().enumerate() {
        let marked = method(&format!(r#", "{mark}":true"#));
        let mut expected = vec![false;5];
        expected[i] = true;
        assert_eq!(marked.methods[0].marks.as_slice(), expected, "{mark}");
        let error = Err("query: changed (it may only gain outputs)".into());
        assert_eq!(check(&old,&marked),error,"{mark}");
        assert_eq!(check(&marked,&old),error,"{mark}");
    }
}

/// Missing, whole-method and selected keys differ; released methods cannot change their identity.
#[test]
fn method_keys() {
    let text = |extra: &str| file(1,"","",&format!(r#", "methods":[{{"id":1,"name":"query","params":"h","class":"input"{extra}}}]"#));
    let plain = read(&text(""),1).unwrap();
    assert_eq!(plain.keys(&plain.methods[0]),None);
    for (extra,want) in [(r#", "key":[]"#,vec![]),(r#", "key":["object"]"#,vec!["object"]),(r#", "state":true"#,vec!["object"])] {
        let d = read(&text(extra),1).unwrap();
        assert_eq!(d.keys(&d.methods[0]).map(|f| f.iter().map(|f| f.name.as_str()).collect::<Vec<_>>()),Some(want));
        assert_eq!(check(&plain,&d),Err("query: changed (it may only gain outputs)".into()));
        assert_eq!(check(&d,&plain),Err("query: changed (it may only gain outputs)".into()));
    }
    for key in ["null","false","1",r#""object""#,r#"[1]"#,r#"["missing"]"#,r#"["object","object"]"#] {
        assert_eq!(read(&text(&format!(r#", "key":{key}"#)),1).map(|_|()),Err("query: key is a list of unique parameter names".into()),"{key}");
    }
    assert_eq!(read(&text(r#", "state":true,"key":[]"#),1).map(|_|()),Err("query: a state query keys all params".into()));
    let reversed = text(r#", "key":["later","object"]"#).replace(r#"{"name": "object", "type": "u64"}"#,r#"{"name":"object","type":"u64"},{"name":"later","type":"u64"}"#);
    assert_eq!(read(&reversed,1).map(|_|()),Err("query: key is a list of unique parameter names".into()));
}

/// The protocol's definitions load, each version checked against the one before.
#[test]
fn definitions() {
    versions(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../messages/versions")).unwrap();
}

/// Frame sequences compose with ordinary optional/list wrappers; a bare frame is not a field kind.
#[test]
fn frame_sequences() {
    let text = file(1, "", r#", {"name":"record","kind":"message","fields":[{"name":"items","type":"[frame]"},{"name":"maybe","type":"[frame]?"},{"name":"groups","type":"[[frame]]"}]}"#, "");
    let d = read(&text, 1).unwrap();
    let Body::Message(fields) = &d.get("record").unwrap().body else { unreachable!() };
    assert_eq!(fields.iter().map(|f| f.kind.text()).collect::<Vec<_>>(), ["[frame]", "[frame]?", "[[frame]]"]);
    assert_eq!(read(&text.replace("[frame]", "frame"), 1).map(|_| ()), Err("record.items: unknown type".into()));
}

/// Released files pin exact bytes; the unpinned draft and new version still load as whole definitions.

/// Reference: Python hashlib.sha256(bytes(i%251 for i in range(n))).hexdigest(), padding/block boundaries.
#[test]
fn fingerprints() {
    for (n, expected) in [
        (0,"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"),
        (1,"6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d"),
        (55,"463eb28e72f82e0a96c0a4cc53690c571281131f672aa229e0d45ae59b598b59"),
        (56,"da2ae4d6b36748f2a318f23e7ab1dfdf45acdc9d049bd80e59de82a60895f562"),
        (63,"29af2686fd53374a36b0846694cc342177e428d1647515f078784d69cdb9e488"),
        (64,"fdeab9acf3710362bd2658cdc9a29e8f9c757fcf9811603a8c447cd1d9151108"),
        (65,"4bfd2c8b6f1eec7a2afeb48b934ee4b2694182027e6d0fc075074f2fabb31781"),
        (127,"92ca0fa6651ee2f97b884b7246a562fa71250fedefe5ebf270d31c546bfea976"),
        (128,"471fb943aa23c511f6f72f8d1652d9c880cfa392ad80503120547703e56a2be5"),
        (129,"5099c6a56203f9687f7d33f4bfdf576d31dc91f6b695ecea38b2770c87631135"),
        (1024,"2bce1ba628720664be4b9fdd77aae0678e5f0f3f02fc6ff641ec879094f6a404"),
    ] {
        let bytes: Vec<_> = (0..n).map(|i| (i%251) as u8).collect();
        let hash: String = crate::hash(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hash,expected,"{n}");
    }
}

/// Secrecy and clocks are capture metadata: they never change the live wire. A later version may mark a field, and may
/// unmask one whose value turned out to be public (a public key); a clock is never removed or moved. A clock marks an
/// integer (or an optional one): on anything else it would blank all the field holds.
#[test]
fn field_marks() {
    let plain = file(1, BASE, TYPES, "");
    let old = read(&plain, 1).unwrap();
    let (x, w) = (r#"{"name": "x", "type": "u8"}"#, r#"{"name": "w", "type": "u16"}"#);
    for (mark, of) in [("secret", (|f: &Field| f.secret) as fn(&Field) -> bool), ("clock", |f: &Field| f.clock)] {
        let on = |field: &str| plain.replace(field, &field.replace('}', &format!(r#", "{mark}": true}}"#)));
        let marked = on(x);
        let new = read(&marked, 1).unwrap();
        assert_eq!([&old, &new].map(|d| d.fields(&d.frames[0]).iter().map(of).collect::<Vec<_>>()), [vec![false, false], vec![true, false]]);
        assert_eq!(crate::rust::generate(&old),crate::rust::generate(&new));
        let changed = Err("a: changed (only appending fields is allowed)".to_string());
        let removed = if mark == "secret" { Ok(()) } else { changed };
        assert_eq!([check(&old,&new), check(&new,&old), check(&new,&read(&on(w),1).unwrap())], [Ok(()), removed.clone(), removed]);
        assert_eq!(read(&marked.replace("true","false"),1).unwrap(),old);
        for invalid in ["0", "null", "\"true\""] {
            assert_eq!(read(&marked.replace("true",invalid),1).map(|_|()),Err(format!("a.x: {mark} is a boolean")));
        }
    }
    let clocked = plain.replace(r#"{"name": "y", "type": "p"}"#, r#"{"name": "y", "type": "p", "clock": true}"#);
    assert_eq!(read(&clocked,1).map(|_|()),Err("a.y: a clock is an integer, or an optional one".into()));
}
