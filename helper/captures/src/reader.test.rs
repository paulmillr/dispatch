use super::*;
use messages::api::{self,Call,Envelope,EnvelopeCall,EnvelopeCancel,EnvelopeNotify,EnvelopeResult,Outcome};

fn capture(rows:&[(&str,&str,Vec<u8>,Vec<u8>)])->Vec<u8> {
    let mut out=trace::Writer::new(Vec::new(),&Header{layer:Layer::Native,wire:0}).unwrap();
    for (sequence,(stream,op,args,output)) in rows.iter().enumerate() {
        out.push(&trace::Record{section:(*stream).into(),clock:0,op:(*op).into(),args:args.clone(),sequence:sequence as u64,output:output.clone(),error:None}).unwrap();
    }
    out.finish().unwrap()
}

fn open(kind:Kind)->Vec<u8> {
    let mut args=vec![kind.0];wire::bytes(&mut args,b"test");wire::Put::put(&None::<u32>,&mut args);args
}

fn frame(envelope:Envelope,tail:&[u8])->Vec<u8> {
    let mut body=Vec::new();envelope.write(&mut body);
    let mut c=Cursor::new(&body);let tag=c.varint().unwrap();let mut value=c.bytes().unwrap().to_vec();value.extend(tail);
    let mut out=Vec::new();wire::sized(&mut out,|out|{wire::varint(out,tag);wire::bytes(out,&value)});out
}

fn printed(bytes:&[u8])->String {
    let mut out=Vec::new();inspect(bytes,64 << 20,&mut out).unwrap();String::from_utf8(out).unwrap()
}

#[test]
fn newer_fields_and_variants_stay_visible_in_whole_record_output() {
    // Every field this reader knows is written (one left out at its default would take the newer field's byte).
    let mut params=Vec::new();api::MuxCreateParams{parent:4,environment:Some(Vec::new()),..Default::default()}.write(&mut params);params.push(40);
    let mut value=Vec::new();api::MuxCreated{node:7,pane:8}.write(&mut value);value.push(41);
    let mut notify=Vec::new();api::MuxBackendsState{object:9,version:1,..Default::default()}.write(&mut notify);notify.push(42);
    let part=api::commands::MuxCreate::PART;
    let call=Envelope::Call(EnvelopeCall{route:0,call:1,part,command:api::commands::MuxCreate::ID,params});
    let bytes=capture(&[
        ("link","open",open(Kind::FRAMES),vec![]),
        ("link","read",vec![],frame(call,&[])),
        ("link","write",vec![],frame(Envelope::Result(EnvelopeResult{route:0,call:1,outcome:Outcome::Ok(value)}),&[])),
        ("link","write",vec![],frame(Envelope::Notify(EnvelopeNotify{route:0,part,notify:0,data:notify}),&[])),
        ("link","read",vec![],frame(Envelope::Cancel(EnvelopeCancel{route:0,call:1}),&[43])),
        ("link","write",vec![],frame(Envelope::Unknown(127,vec![44,45]),&[])),
        ("link","write",vec![],frame(Envelope::Unknown(128,vec![]),&[])),
        ("link","write",vec![],frame(Envelope::Result(EnvelopeResult{route:0,call:1,outcome:Outcome::Unknown(127,vec![46])}),&[])),
        ("link","read",vec![],frame(Envelope::Call(EnvelopeCall{route:0,call:2,part:99,command:99,params:vec![47]}),&[])),
        ("link","write",vec![],frame(Envelope::Notify(EnvelopeNotify{route:0,part:99,notify:99,data:vec![]}),&[])),
        ("link","read",vec![],frame(Envelope::Call(EnvelopeCall{route:0,call:3,part,command:api::commands::MuxCreate::ID,params:vec![128]}),&[])),
        ("link","close",vec![],vec![]),
    ]);
    assert_eq!(printed(&bytes),concat!(
        "0 open link pid=None system=\"test\"\n",
        "0 in link route=0 call=1 mux.create params=Mux(Create(MuxCreateParams { parent: 4, axis: None, directory: None, command: None, wait: false, login: None, detached: false, environment: Some([]) })) [unknown, reader older than capture: mux_create_params fields [40]] fields=10\n",
        "0 out link route=0 call=1 mux.create value=MuxCreated { node: 7, pane: 8 } [unknown, reader older than capture: mux_created fields [41]] fields=3\n",
        "0 out link route=0 notify mux.backends value=Mux(Backends(MuxBackendsState { object: 9, version: 1, backends: MuxBackends { multiplexers: [], backends: [], failure: None } })) [unknown, reader older than capture: mux_backends_state fields [42]] fields=7\n",
        "0 in link route=0 call=1 cancel mux.create [unknown, reader older than capture: envelope_cancel fields [43]]\n",
        "0 out link Unknown(127, [44, 45]) [unknown, reader older than capture: envelope variant=127 [44, 45]]\n",
        "0 out link Unknown(128, []) [unknown, reader older than capture: envelope variant=128 []]\n",
        "0 out link route=0 call=1 mux.create value=Unknown(127, [46]) [unknown, reader older than capture: outcome variant=127 [46]]\n",
        "0 in link route=0 call=2 99.99 params=unknown, reader older than capture [47]\n",
        "0 out link route=0 notify 99.99 value=unknown, reader older than capture []\n",
        "0 in link route=0 call=3 mux.create params=unknown, reader older than capture [128] fields=1\n",
        "0 close link\n",
        "[unknown, reader older than capture: mux.backends failed generated schema decoding]\n",
        "[unknown, reader older than capture: mux.create failed generated schema decoding]\n",
        "[unknown, reader older than capture: state payload failed generated schema decoding]\n",
    ));
}

#[test]
fn capture_metadata_and_unknown_stream_kinds_are_not_dropped() {
    let mut args=open(Kind::BYTES);args.push(40);
    let mut peer=Vec::new();wire::text(&mut peer,"192.0.2.1:9");peer.extend([3,43]);
    let bytes=capture(&[
        ("bytes","open",args,vec![]),("bytes","read",vec![41],b"x".to_vec()),("bytes","close",vec![42],vec![]),
        ("udp","open",open(Kind::DATAGRAMS),vec![]),("udp","write",peer,vec![1,2]),("udp","close",vec![],vec![]),
        ("new","open",open(Kind(99)),vec![]),("new","read",vec![],vec![44,45]),("new","close",vec![],vec![]),
    ]);
    let mut reader=Reader::new(bytes.as_slice(),64 << 20).unwrap();let mut extra=Vec::new();
    for _ in 0.. {if reader.next().unwrap().is_none(){break}extra.push(reader.extra().to_vec());}
    assert_eq!(extra,vec![vec![40],vec![41],vec![42],vec![],vec![43],vec![],vec![],vec![],vec![]]);
    assert_eq!(reader.extra(),&[]);
    assert_eq!(printed(&bytes),concat!(
        "0 open bytes pid=None system=\"test\" [unknown, reader older than capture: capture_open fields [40]]\n",
        "0 bytes Read([120], None) [unknown, reader older than capture: capture_record fields [41]]\n",
        "0 close bytes [unknown, reader older than capture: capture_record fields [42]]\n",
        "0 open udp pid=None system=\"test\"\n",
        "0 udp Write([1, 2], Some(Peer { address: \"192.0.2.1:9\", tos: 3 })) [unknown, reader older than capture: capture_peer fields [43]]\n",
        "0 close udp\n",
        "0 open new pid=None system=\"test\" [unknown, reader older than capture: capture_kind variant=99 [99]]\n",
        "0 new unknown, reader older than capture [44, 45]\n",
        "0 close new\n",
    ));
}

#[test]
fn built_fingerprint_matches_the_sorted_raw_definitions() {
    let root=std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../protocol/messages");
    let mut dirs=vec![root.join("api"),root.join("versions")];let mut files=Vec::new();
    for at in 0.. {if at==dirs.len(){break}for item in std::fs::read_dir(&dirs[at]).unwrap(){let p=item.unwrap().path();if p.is_dir(){dirs.push(p)}else if p.extension().is_some_and(|s|s=="json"){files.push(p)}}}
    files.sort();let mut hash=messages::sha256::State::new();
    for file in files {hash.update(file.strip_prefix(&root).unwrap().to_str().unwrap().as_bytes());hash.update(&[0]);hash.update(&std::fs::read(file).unwrap());hash.update(&[0]);}
    let expected:String=hash.finish().iter().map(|b|format!("{b:02x}")).collect();
    assert_eq!(env!("DISPATCH_CAPTURE_DEFINITIONS"),expected);
}
