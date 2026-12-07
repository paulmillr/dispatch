// Behavioral input construction shared by capture, helper and replay unit tests. No recorded bytes.
pub(crate) fn surface() -> Vec<u8> {
    use captures::{Entry, Event, Kind, Open, Writer};
    use messages::{api::{self as a, Call}, wire};
    let input = [
        a::Envelope::Call(a::EnvelopeCall { route: 0, call: 129, part: a::commands::MuxOpen::PART, command: a::commands::MuxOpen::ID,
            params: a::MuxOpenParams { object: 9, key: a::MuxKey::Backends, ..Default::default() }.encoded() }),
        a::Envelope::Call(a::EnvelopeCall { route: 7, call: 130, part: 99, command: 0, params: Vec::new() }),
    ];
    let note = a::Notify::Mux(a::notify::Mux::Backends(a::MuxBackendsState { object: 9, version: 1, ..Default::default() }));
    let output = [
        a::Envelope::Result(a::EnvelopeResult { route: 0, call: 129, outcome: a::Outcome::Ok(Vec::new()) }),
        a::Envelope::Result(a::EnvelopeResult { route: 7, call: 130, outcome: a::Outcome::Error("route not open".into()) }),
        a::Envelope::Notify(a::EnvelopeNotify { route: 0, part: note.id().0, notify: note.id().1, data: note.encoded() }),
    ];
    let mut writer = Writer::new(Vec::new()).unwrap();
    writer.push(&Entry { stream: "link".into(), clock: 0, event: Event::Open(Open { kind: Kind::FRAMES, name: b"app".to_vec(), ..Default::default() }), error: None }).unwrap();
    for (incoming, clock, envelopes) in [(true, 289437090, input.as_slice()), (false, 289578283, output.as_slice())] {
        for e in envelopes { let mut bytes = Vec::new(); wire::sized(&mut bytes, |out| e.write(out)); writer.frames("link", clock, incoming, &bytes).unwrap(); }
    }
    let mut bytes = Vec::new(); wire::sized(&mut bytes, |out| a::Envelope::Cancel(a::EnvelopeCancel { route: 0, call: 129 }).write(out));
    writer.frames("link", 289600000, true, &bytes).unwrap();
    writer.push(&Entry { stream: "link".into(), clock: 289600001, event: Event::Close, error: None }).unwrap();
    writer.finish().unwrap()
}
