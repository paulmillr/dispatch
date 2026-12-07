use super::*;
use super::mask::{Recorder, TEST_SCHEMA};
use messages::api::{self, Call, Envelope, EnvelopeCall, EnvelopeResult, Outcome, commands};

fn encoded(envelope: &Envelope) -> Vec<u8> {
    let mut bytes = Vec::new();
    wire::sized(&mut bytes, |out| envelope.write(out));
    bytes
}

fn rows(secret: &str) -> Vec<Entry> {
    let call = |route, call, part, command, params| Envelope::Call(EnvelopeCall { route, call, part, command, params });
    let request = api::SshOpenParams { destination: secret.into(), server: Some(secret.into()),
        transport: api::SshTransport::Openssh(api::SshTransportOpenssh { command: vec![secret.into(), secret.into()] }),
        pipe: Some(true), ..Default::default() };
    let mut file = Vec::new();
    commands::FilesRead::write_result(&api::FilesReadResult { path: secret.as_bytes().to_vec(), ..Default::default() }, &mut file);
    let mut host = Vec::new();
    commands::SshHost::write_result(&Default::default(), &mut host);
    let events = [
        Event::Open(Open { kind: Kind::FRAMES, ..Default::default() }),
        Event::Read(encoded(&call(9, 1, commands::FilesRead::PART, commands::FilesRead::ID,
            api::FilesReadParams { object: 1, path: b"public".to_vec(), ..Default::default() }.encoded())), None),
        // Both directions may use the same route/call. Their result types must remain separate.
        Event::Write(encoded(&call(9, 1, commands::SshHost::PART, commands::SshHost::ID, Vec::new())), None),
        Event::Read(encoded(&call(0, 2, commands::SshOpen::PART, commands::SshOpen::ID, request.encoded())), None),
        Event::Write(encoded(&Envelope::Result(EnvelopeResult { route: 9, call: 1, outcome: Outcome::Ok(file) })), None),
        Event::Read(encoded(&Envelope::Result(EnvelopeResult { route: 9, call: 1, outcome: Outcome::Ok(host) })), None),
        Event::Write(encoded(&Envelope::Result(EnvelopeResult { route: 0, call: 2, outcome: Outcome::Unsupported })), None),
        Event::Close,
    ];
    events.into_iter().enumerate().map(|(clock, event)| Entry { stream: "link".into(), clock: clock as u64, event, error: None }).collect()
}

fn recorded(rows: &[Entry]) -> Vec<u8> {
    let mut writer = Writer::new(Vec::new()).unwrap();
    writer.mask = Recorder::new(&TEST_SCHEMA);
    for (at, entry) in rows.iter().enumerate() {
        if at == 3 {
            let Event::Read(bytes, _) = &entry.event else { unreachable!() };
            writer.frames(&entry.stream, entry.clock, true, bytes).unwrap();
        } else { writer.push(entry).unwrap(); }
    }
    writer.finish().unwrap()
}

struct Side { rows: Vec<Entry>, at: usize }

#[test]
fn delayed_expected_values_keep_their_secret_markers() {
    let source = rows(include_str!("../README.md"));
    let bytes = recorded(&source);
    let mut reader = Reader::new(&bytes[..], 1 << 20).unwrap();
    let mut expected = Vec::new();
    for _ in 0.. {
        let Some(value) = reader.expected().unwrap() else { break };
        expected.push(value);
    }
    let mut actual = rows(include_str!("lib.rs"));
    let matches: Vec<_> = expected.iter().zip(&actual).map(|(wanted,got)| (wanted.record,wanted.matches(got))).collect();
    assert_eq!(matches, (0..8).map(|i|(i,true)).collect::<Vec<_>>());
    actual[4].stream.push_str("-other");
    let matches: Vec<_> = expected.iter().zip(&actual).map(|(wanted,got)| (wanted.record,wanted.matches(got))).collect();
    assert_eq!(matches, (0..8).map(|i|(i,i!=4)).collect::<Vec<_>>());
}
impl super::Side for Side {
    fn step(&mut self, _: u64, event: Option<&Entry>, out: &mut Vec<Entry>) -> io::Result<()> {
        if event.is_none() { out.push(self.rows[self.at].clone()); }
        self.at += 1;
        Ok(())
    }
}

#[test]
fn secrets_have_markers_and_no_contents_or_lengths() {
    // Real public source texts, deliberately crossing the wire's length-prefix widths.
    let secrets = ["", include_str!("../README.md"), include_str!("lib.rs")];
    let expected = rows("");
    let reference = recorded(&expected);
    if let Some(path) = std::env::var_os("DISPATCH_TEST_CAPTURE") { std::fs::write(path,&reference).unwrap(); }
    for secret in secrets {
        let bytes = recorded(&rows(secret));
        assert_eq!(bytes, reference, "secret content and length cannot affect any captured byte");
        let (_, raw) = trace::read(&bytes[..], 1 << 20).unwrap();
        if !secret.is_empty() {
            assert!(!bytes.windows(secret.len()).any(|w|w == secret.as_bytes()));
            assert!(raw.iter().all(|r| !r.output.windows(secret.len()).any(|w|w == secret.as_bytes())
                && !r.args.windows(secret.len()).any(|w|w == secret.as_bytes())));
        }
        let mut reader = Reader::new(&bytes[..], 1 << 20).unwrap();
        let (mut got, mut marked) = (Vec::new(), Vec::new());
        for _ in 0.. {
            let Some(entry) = reader.next().unwrap() else { break };
            marked.push(reader.masked());
            got.push(entry);
        }
        assert_eq!((got,marked),(expected.clone(),vec![0,0,0,4,1,0,0,0]));
        assert_eq!(replay(&bytes[..],1 << 20,&mut Side { rows:rows(secret),at:0 }).unwrap(),Report { records:8,writes:3 });
    }
    let mut wrong = rows(secrets[1]);
    let Event::Write(bytes,_) = &mut wrong[4].event else { unreachable!() };
    let mut c = Cursor::new(bytes);
    let body = c.bytes().unwrap();
    let Envelope::Result(mut result) = Envelope::decode(body).unwrap() else { unreachable!() };
    result.route += 1;
    *bytes = encoded(&Envelope::Result(result));
    let error = replay(&reference[..],1 << 20,&mut Side { rows:wrong,at:0 }).unwrap_err();
    assert!(error.to_string().contains("record 4"));
    assert!(!error.to_string().contains(secrets[1]));
}

#[test]
fn mask_plans_are_complete_and_certify_their_markers() {
    let bytes = recorded(&rows(include_str!("../README.md")));
    let (header, rows) = trace::read(&bytes[..],1 << 20).unwrap();
    let at = rows.iter().position(|r| !r.args.is_empty() && r.op == "read.masked").unwrap();
    // Every truncation or a missing mask marker is rejected; no fallback treats masked bytes as a real empty value.
    for cut in 0..rows[at].args.len() {
        let mut changed = rows.clone(); changed[at].args.truncate(cut);
        let mut writer = trace::Writer::new(Vec::new(),&header).unwrap();
        for row in &changed { writer.push(row).unwrap(); }
        let bytes = writer.finish().unwrap();
        let mut reader = Reader::new(&bytes[..],1 << 20).unwrap();
        assert!((0..=at).try_for_each(|_|reader.next().map(|_|())).is_err());
    }
    let mut changed = rows;
    let Event::Read(original,_) = &self::rows(include_str!("../README.md"))[3].event else { unreachable!() };
    changed[at].output = original.clone();
    let mut writer = trace::Writer::new(Vec::new(),&header).unwrap();
    for row in &changed { writer.push(row).unwrap(); }
    let bytes = writer.finish().unwrap();
    let mut reader = Reader::new(&bytes[..],1 << 20).unwrap();
    assert!((0..=at).try_for_each(|_|reader.next().map(|_|())).is_err());
}

#[test]
fn an_unknown_payload_cannot_bypass_masking() {
    let mut writer = Writer::new(Vec::new()).unwrap();
    writer.push(&rows("")[0]).unwrap();
    let bytes = encoded(&Envelope::Call(EnvelopeCall { route:0,call:1,part:u16::MAX,command:0,
        params:include_bytes!("../README.md").to_vec() }));
    let entry = Entry { stream:"link".into(),clock:1,event:Event::Read(bytes,None),error:None };
    assert!(writer.push(&entry).is_err());
    assert!(writer.finish().is_err(),"a refused payload cannot leave a certified partial capture");
}

#[test]
fn every_frame_is_masked_before_the_reader_checks_the_record() {
    let source = rows(include_str!("../README.md"));
    let empty = rows("");
    let mut writer = Writer::new(Vec::new()).unwrap(); writer.mask = Recorder::new(&TEST_SCHEMA);
    writer.push(&source[0]).unwrap();
    let mut entry = source[3].clone();
    let Event::Read(bytes,_) = &mut entry.event else { unreachable!() };
    bytes.extend_from_within(..);
    writer.push(&entry).unwrap(); writer.push(source.last().unwrap()).unwrap();
    let bytes = writer.finish().unwrap();
    let (_, raw) = trace::read(&bytes[..],1 << 20).unwrap();
    let Event::Read(expected,_) = &empty[3].event else { unreachable!() };
    assert_eq!(raw[1].output,[expected.as_slice(),expected].concat());
    assert_eq!(super::mask::Plan::decode(&raw[1].args).unwrap().count(),8);
    let mut reader = Reader::new(&bytes[..],1 << 20).unwrap(); reader.next().unwrap();
    assert_eq!(reader.next().unwrap_err().to_string(),"invalid capture: a frames record that is not one whole frame");
}

#[test]
fn the_parts_live_auth_annotations_mask_both_directions() {
    let events = |secret: &str| {
        let mut entries = vec![rows("").remove(0)];
        let calls = [
            (commands::SshPassword::ID, api::SshPasswordParams { open:17 }.encoded(),
                api::SshPasswordResult { password:Some(secret.into()) }.encoded()),
            (commands::SshKeyboardInteractive::ID, api::SshKeyboardInteractiveParams { open:17, ..Default::default() }.encoded(),
                api::SshKeyboardInteractiveResult { answers:Some(vec![secret.into(),secret.into()]) }.encoded()),
            (commands::SshSign::ID, api::SshSignParams { open:17,key:"public".into(),data:secret.as_bytes().to_vec(),hash:None }.encoded(),
                api::SshSignResult { signature:Some(secret.as_bytes().to_vec()) }.encoded()),
        ];
        for (at,(command,params,result)) in calls.into_iter().enumerate() {
            let call=at as u64+1;
            for event in [
                Event::Write(encoded(&Envelope::Call(EnvelopeCall { route:0,call,part:commands::SshPassword::PART,command,params })),None),
                Event::Read(encoded(&Envelope::Result(EnvelopeResult { route:0,call,outcome:Outcome::Ok(result) })),None),
            ] { entries.push(Entry { clock:entries.len() as u64,event,..entries[0].clone() }); }
        }
        entries.push(Entry { clock:entries.len() as u64,event:Event::Close,..entries[0].clone() });
        entries
    };
    let mut reference=None;
    for secret in ["",include_str!("../README.md"),include_str!("lib.rs")] {
        let mut writer=Writer::new(Vec::new()).unwrap();
        for entry in events(secret) { writer.push(&entry).unwrap(); }
        let bytes=writer.finish().unwrap();
        let (_,raw)=trace::read(&bytes[..],1 << 20).unwrap();
        if !secret.is_empty() { assert!(raw.iter().all(|r| !r.output.windows(secret.len()).any(|w|w==secret.as_bytes()))); }
        let mut reader=Reader::new(&bytes[..],1 << 20).unwrap();
        let (mut got,mut counts)=(Vec::new(),Vec::new());
        for _ in 0.. {
            let Some(entry)=reader.next().unwrap() else { break };
            got.push(entry);counts.push(reader.masked());
        }
        // keyboard-interactive's name and instruction are secret since schema v4 (299e58c5): its call masks both.
        assert_eq!((got,counts),(events(""),vec![0,0,1,2,2,1,1,0]));
        drop(reader);
        if let Some(expected)=&reference { assert_eq!(&bytes,expected); } else { reference=Some(bytes); }
    }
}
