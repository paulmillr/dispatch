use super::*;

/// Whole outputs are checked independently of the packet oracle, including every public notification field.
#[test]
fn whole_host_answers_and_notifications_name_the_original_record() {
    let source = crate::test_capture::surface();
    let mut reader = Reader::new(source.as_slice(),64 << 20).unwrap();
    for _ in 0.. {
        let Some(expected) = reader.expected().unwrap() else { break };
        let Event::Write(bytes,_) = &expected.entry.event else { continue };
        let mut bytes = bytes.clone();
        let actual = helper::surface::envelopes(&mut bytes).unwrap();
        let stream = &expected.entry.stream;
        Oracle::frames(std::slice::from_ref(&expected),&actual,stream,0).unwrap();
        let mut changed = actual.clone();
        match &mut changed[0] {
            Envelope::Result(result) => result.outcome = api::Outcome::Error("changed host answer".into()),
            Envelope::Notify(note) => note.data[0] ^= 1,
            _ => unreachable!("this real fixture writes results and notifications"),
        }
        let label = captures::label(&actual[0]);
        assert_eq!(Oracle::frames(std::slice::from_ref(&expected),&changed,stream,0).unwrap_err().to_string(),
            format!("capture record {}: whole {stream} envelope differs (recorded {label}, live {label})",expected.record));
        assert_eq!(Oracle::frames(std::slice::from_ref(&expected),&[],stream,0).unwrap_err().to_string(),
            format!("capture record {}: whole {stream} envelope differs (recorded {label}, live none)",expected.record));
    }
}

/// A peer link's output compared stream by stream, whichever pass sent it: an object's whole state converges (only the
/// last one sent counts, at whatever version: it is the recorded last), every other stream is exact and in its order,
/// and streams do not order each other.
#[test]
fn streams_compare_in_their_own_order_and_states_converge() {
    let envelope = |notify: api::Notify| Envelope::Notify(api::EnvelopeNotify { route: 0, part: notify.id().0, notify: notify.id().1, data: notify.encoded() });
    let state = |object: u32, version: u64, status: i32| envelope(api::Notify::Pty(api::notify::Pty::State(api::PtyUpdate { object, version, status: Some(status), ..Default::default() })));
    let gone = |object: u32, version: u64| envelope(api::Notify::Pty(api::notify::Pty::Gone(api::StateGone { object, version })));
    let result = |call: u64| Envelope::Result(api::EnvelopeResult { route: 0, call, outcome: api::Outcome::Error("done".into()) });
    let recorded = [state(1,1,1), state(1,2,2), gone(2,1), state(1,3,3), result(7), gone(2,2), state(3,1,9)];
    let mut writer = captures::Writer::new(Vec::new()).unwrap();
    writer.push(&Entry { stream: "app".into(), clock: 0, event: Event::Open(captures::Open { kind: captures::Kind::FRAMES, ..Default::default() }), error: None }).unwrap();
    for item in &recorded { let Event::Write(bytes,_) = frame("app",0,false,item).event else { unreachable!() }; writer.frames("app",0,false,&bytes).unwrap(); }
    let bytes = writer.finish().unwrap();
    let mut reader = Reader::new(&bytes[..],64 << 20).unwrap();
    let mut outputs = Vec::new();
    while let Some(expected) = reader.expected().unwrap() { if matches!(expected.entry.event,Event::Write(..)) { outputs.push(expected) } }
    let run = |passes: &[&[Envelope]]| -> io::Result<()> {
        let mut streams = Streams::new("app",&outputs)?;
        for (now,pass) in passes.iter().enumerate() { streams.observe(now as u64,pass)?; }
        streams.finish()
    };
    // Intermediate states skipped, one the recording never had, the last at another version; streams interleaved
    // otherwise; later passes.
    run(&[&[result(7)], &[gone(2,1), state(3,1,9), state(1,7,5)], &[state(1,9,3), gone(2,2)]]).unwrap();
    // Every state sent, one of them twice.
    run(&[&[state(1,1,1), state(1,1,1), state(1,2,2), state(1,3,3), gone(2,1), gone(2,2), result(7), state(3,1,9)]]).unwrap();
    let error = |passes: &[&[Envelope]]| run(passes).unwrap_err().to_string();
    // A state ending otherwise, one never sent, one of an unrecorded object.
    assert!(error(&[&[state(1,3,3), state(1,2,2), gone(2,1), gone(2,2), result(7), state(3,1,9)]]).contains("whole app state ends otherwise (recorded notify pty.state, live notify pty.state)"));
    assert!(error(&[&[gone(2,1), gone(2,2), result(7), state(3,1,9)]]).contains("app stream ended before its recorded last state"));
    assert!(error(&[&[state(4,1,1)]]).contains("unrecorded app state (live notify pty.state)"));
    // An exact stream out of its order, one more than recorded, one short.
    assert!(error(&[&[gone(2,2)]]).contains("whole app envelope differs (recorded notify pty.gone, live notify pty.gone)"));
    assert!(error(&[&[result(7), result(7)]]).contains("extra app envelope (live result)"));
    assert!(error(&[&[state(1,3,3), gone(2,1), result(7), state(3,1,9)]]).contains("app stream ended before its recorded envelope"));
}
