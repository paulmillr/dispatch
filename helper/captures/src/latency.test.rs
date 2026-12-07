use super::*;
use crate::{Entry,Event,Reader,Writer};
use messages::{api,wire::{self,Cursor}};



fn measured(input:&[u8])->String {
    let mut out=Vec::new();latency(input,64 << 20,&mut out).unwrap();String::from_utf8(out).unwrap()
}

fn entries()->Vec<Entry> {
    let real = crate::test_capture::surface();
    let mut reader=Reader::new(&real[..],64 << 20).unwrap();
    std::iter::from_fn(||reader.next().transpose()).collect::<std::io::Result<_>>().unwrap()
}

fn recorded(entries:&[Entry])->Vec<u8> {
    let mut writer=Writer::new(Vec::new()).unwrap();
    for entry in entries { writer.push(entry).unwrap(); }
    writer.finish().unwrap()
}

#[test]
fn real_call_results() {
    let real = crate::test_capture::surface();
    assert_eq!(measured(&real),concat!(
        "{\"metric\":\"call\",\"record\":1,\"result\":3,\"clock\":289437090,\"ns\":141193,\"stream\":\"link\",\"direction\":\"in\",\"route\":0,\"call\":129,\"command\":\"mux.open\",\"status\":\"ok\"}\n",
        "{\"metric\":\"call\",\"record\":2,\"result\":4,\"clock\":289437090,\"ns\":141193,\"stream\":\"link\",\"direction\":\"in\",\"route\":7,\"call\":130,\"command\":\"99.0\",\"status\":\"error\"}\n",
    ));
}

#[test]
fn call_namespaces_are_directional() {
    let mut entries=entries();
    for index in [1,2,3,4] {
        let bytes=match &mut entries[index].event { Event::Read(b,_)|Event::Write(b,_)=>b,_=>unreachable!() };
        let mut c=Cursor::new(bytes);let body=c.bytes().unwrap();
        let envelope=match api::Envelope::decode(body).unwrap() {
            api::Envelope::Call(mut c)=>{ c.route=0;c.call=129;api::Envelope::Call(c) },
            api::Envelope::Result(mut r)=>{ r.route=0;r.call=129;api::Envelope::Result(r) },_=>unreachable!(),
        };
        bytes.clear();wire::sized(bytes,|out|envelope.write(out));
        if index==1 || index==3 {
            entries[index].event=match entries[index].event.clone() { Event::Read(b,p)=>Event::Write(b,p),Event::Write(b,p)=>Event::Read(b,p),_=>unreachable!() };
        }
    }
    assert_eq!(measured(&recorded(&entries)),concat!(
        "{\"metric\":\"call\",\"record\":1,\"result\":3,\"clock\":289437090,\"ns\":141193,\"stream\":\"link\",\"direction\":\"out\",\"route\":0,\"call\":129,\"command\":\"mux.open\",\"status\":\"ok\"}\n",
        "{\"metric\":\"call\",\"record\":2,\"result\":4,\"clock\":289437090,\"ns\":141193,\"stream\":\"link\",\"direction\":\"in\",\"route\":0,\"call\":129,\"command\":\"99.0\",\"status\":\"error\"}\n",
    ));
}

#[test]
fn incomplete_calls_are_not_zero_latency() {
    let real = crate::test_capture::surface();
    let mut entries=entries();
    entries.remove(4);entries.remove(3); // Retain both calls, the later cancel and complete capture close.
    assert_eq!(measured(&recorded(&entries)),concat!(
        "{\"metric\":\"call\",\"record\":1,\"result\":null,\"clock\":289437090,\"ns\":null,\"stream\":\"link\",\"direction\":\"in\",\"route\":0,\"call\":129,\"command\":\"mux.open\",\"status\":\"cancelled\"}\n",
        "{\"metric\":\"call\",\"record\":2,\"result\":null,\"clock\":289437090,\"ns\":null,\"stream\":\"link\",\"direction\":\"in\",\"route\":7,\"call\":130,\"command\":\"99.0\",\"status\":\"unfinished\"}\n",
    ));
    let mut out=Vec::new();assert!(latency(&real[..real.len()-1],64 << 20,&mut out).is_err());
}

fn envelope(value:api::Envelope,clock:u64,incoming:bool)->Entry {
    let mut bytes=Vec::new();wire::sized(&mut bytes,|out|value.write(out));
    Entry { stream:"link".into(),clock,event:if incoming { Event::Read(bytes,None) } else { Event::Write(bytes,None) },error:None }
}

fn view(object:u32,clock:u64,text:&[u8])->Entry {
    use api::Notify;
    let value=Notify::Pty(api::notify::Pty::State(api::PtyUpdate { object,version:clock,state:Some(api::PtyState {
        cols:80,rows:24,lines:vec![api::PtyLine { cols:80,text:text.into(),..Default::default() }],..Default::default()
    }),..Default::default() }));
    let (part,notify)=value.id();
    envelope(api::Envelope::Notify(api::EnvelopeNotify { route:0,part,notify,data:value.encoded() }),clock,false)
}

#[test]
fn input_effect_needs_new_text_on_the_same_object() {
    use api::Call;
    let mut rows=vec![entries().remove(0),view(1,1,b"old")];
    for (call,object,clock) in [(1,1,2),(2,2,3)] {
        rows.push(envelope(api::Envelope::Call(api::EnvelopeCall { route:0,call,part:api::commands::PtyPaste::PART,
            command:api::commands::PtyPaste::ID,params:api::PtyPasteParams { object,text:"fresh".into() }.encoded() }),clock,true));
    }
    rows.extend([view(3,4,b"fresh"),view(1,5,b"old"),view(1,6,b"fresh"),view(2,7,b"fresh")]);
    let output=measured(&recorded(&rows));
    let input=output.lines().filter(|line|line.contains("\"metric\":\"input\"")).collect::<Vec<_>>().join("\n");
    assert_eq!(input,concat!(
        "{\"metric\":\"input\",\"record\":2,\"result\":6,\"clock\":2,\"ns\":4,\"stream\":\"link\",\"direction\":\"in\",\"route\":0,\"call\":1,\"command\":\"pty.paste\",\"object\":1,\"status\":\"visible\"}\n",
        "{\"metric\":\"input\",\"record\":3,\"result\":7,\"clock\":3,\"ns\":4,\"stream\":\"link\",\"direction\":\"in\",\"route\":0,\"call\":2,\"command\":\"pty.paste\",\"object\":2,\"status\":\"visible\"}"
    ));
    assert!(!output.contains("fresh"));
}

#[test]
fn cell_text_and_unchanged_views_do_not_invent_an_effect() {
    assert_eq!(text(&[0,1,3,b'e',0xcc,0x81,2,0xe4,0xb8,0xad,3,4,3,b'e',0xcc,0x81,5,9]),Some(" e\u{301}中 e\u{301}\t".into()));
    assert_eq!(text(&[1,4,b'x']),None);
    let mut rows=vec![entries().remove(0),view(1,1,b"fresh")];
    for (call,bytes) in [(1,b"fresh".as_slice()),(2,b"\x1b[A".as_slice())] {
        use api::Call;
        rows.push(envelope(api::Envelope::Call(api::EnvelopeCall { route:0,call,part:api::commands::PtySend::PART,
            command:api::commands::PtySend::ID,params:api::PtySendParams { object:1,bytes:bytes.into() }.encoded() }),2,true));
    }
    rows.push(view(1,3,b"fresh"));
    let output=measured(&recorded(&rows));
    assert_eq!(output.lines().filter(|line|line.contains("\"metric\":\"input\"")).map(|line|line.rsplit_once("\"status\":").unwrap().1).collect::<Vec<_>>(),vec!["\"unobserved\"}","\"nonliteral\"}"]);
}

#[test]
fn replaced_objects_end_the_old_input_observation() {
    for command in [api::Command::Pty(api::command::Pty::Close(api::PtyCloseParams { object:1 })),
        api::Command::Pty(api::command::Pty::Open(api::PtyOpenParams { object:1,..Default::default() }))] {
        use api::Call;
        let mut rows=vec![entries().remove(0),view(1,1,b"old")];
        rows.push(envelope(api::Envelope::Call(api::EnvelopeCall { route:0,call:1,part:api::commands::PtyPaste::PART,
            command:api::commands::PtyPaste::ID,params:api::PtyPasteParams { object:1,text:"fresh".into() }.encoded() }),2,true));
        let (part,id)=command.id();
        rows.push(envelope(api::Envelope::Call(api::EnvelopeCall { route:0,call:2,part,command:id,params:command.encoded() }),3,true));
        rows.push(view(1,4,b"fresh"));
        let output=measured(&recorded(&rows));
        assert_eq!(output.lines().filter(|line|line.contains("\"metric\":\"input\"")).map(|line|line.rsplit_once("\"status\":").unwrap().1).collect::<Vec<_>>(),vec!["\"closed\"}"]);
    }
}

#[test]
fn repeated_inputs_need_separate_visible_occurrences() {
    use api::Call;
    let mut rows=vec![entries().remove(0),view(1,1,b"")];
    for call in [1,2] { rows.push(envelope(api::Envelope::Call(api::EnvelopeCall { route:0,call,part:api::commands::PtySend::PART,
        command:api::commands::PtySend::ID,params:api::PtySendParams { object:1,bytes:b"a".to_vec() }.encoded() }),2,true)); }
    rows.extend([view(1,3,b"a"),view(1,4,b"aa")]);
    let output=measured(&recorded(&rows));
    assert_eq!(output.lines().filter(|line|line.contains("\"metric\":\"input\"")).map(|line|line.split(",\"clock\"").next().unwrap()).collect::<Vec<_>>(),vec![
        "{\"metric\":\"input\",\"record\":2,\"result\":4","{\"metric\":\"input\",\"record\":3,\"result\":5"]);
}

#[test]
fn completed_call_number_reuse_keeps_each_input_observation() {
    use api::Call;
    let mut rows=vec![entries().remove(0),view(1,1,b"")];
    for (clock,bytes) in [(2,b"a".as_slice()),(4,b"b".as_slice())] {
        rows.push(envelope(api::Envelope::Call(api::EnvelopeCall { route:0,call:7,part:api::commands::PtySend::PART,
            command:api::commands::PtySend::ID,params:api::PtySendParams { object:1,bytes:bytes.into() }.encoded() }),clock,true));
        if clock==2 { rows.push(envelope(api::Envelope::Result(api::EnvelopeResult { route:0,call:7,outcome:api::Outcome::Ok(Vec::new()) }),3,false)); }
    }
    rows.push(view(1,5,b"ab"));
    let output=measured(&recorded(&rows));
    assert_eq!(output.lines().filter(|line|line.contains("\"metric\":\"input\"")).map(|line|line.split(",\"clock\"").next().unwrap()).collect::<Vec<_>>(),vec![
        "{\"metric\":\"input\",\"record\":2,\"result\":5","{\"metric\":\"input\",\"record\":4,\"result\":5"]);
}
