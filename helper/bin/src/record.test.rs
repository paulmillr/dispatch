use super::*;

#[test]
fn every_pass_retains_its_controls_and_whole_frames() {
    let bytes = crate::test_capture::surface();
    let mut reader = captures::Reader::new(&bytes[..],1 << 20).unwrap();
    let mut recording = Recorder::new(Vec::new(),Peer::App,b"helper-%p.rpl.zst").unwrap();
    let mut expected = Vec::new();
    for tick in 0.. {
        let Some(entry) = reader.next().unwrap() else { break };
        let (input,output) = match entry.event {
            captures::Event::Read(mut bytes,_) => (crate::surface::envelopes(&mut bytes).unwrap(),Vec::new()),
            captures::Event::Write(mut bytes,_) => (Vec::new(),crate::surface::envelopes(&mut bytes).unwrap()),
            _ => (Vec::new(),Vec::new()),
        };
        let pass = Pass { now:tick, stop:false, restart:tick == 1, closing:None, ready:vec![(true,false),(false,true)],room:Class::ALL.map(|_|1200),busy:Vec::new(),rto:Some(75),link:None,linked:Vec::new(),failed:None };
        recording.push(&pass,&input,&output).unwrap();
        expected.push((pass,input,output));
    }
    let bytes = recording.finish().unwrap();
    let mut reader = captures::Reader::new(&bytes[..],1 << 20).unwrap();
    let mut actual = Vec::<(Pass,Vec<Envelope>,Vec<Envelope>)>::new();
    for _ in 0.. {
        let Some(entry) = reader.next().unwrap() else { break };
        match (entry.stream.as_str(),entry.event) {
            ("reactor",captures::Event::Read(bytes,_)) => actual.push((Pass::decode(&bytes).unwrap(),Vec::new(),Vec::new())),
            ("app",captures::Event::Read(mut bytes,_)) => actual.last_mut().unwrap().1.extend(crate::surface::envelopes(&mut bytes).unwrap()),
            ("app",captures::Event::Write(mut bytes,_)) => actual.last_mut().unwrap().2.extend(crate::surface::envelopes(&mut bytes).unwrap()),
            _ => {},
        }
    }
    assert_eq!(actual,expected);
}
