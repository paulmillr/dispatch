use super::*;

/// Byte lists that are printable UTF-8 read as text; numbers, control bytes, empty and one-byte lists stay as they are.
#[test]
fn printable_byte_lists_read_as_text() {
    let text = "SystemCallParams { kind: \"file\", input: [34, 47, 116, 109, 112, 34], output: Some([0, 0]), at: Some(3) } \
        cores: [0.0, 1.5] ids: [7] none: [] line: [104, 105, 10]";
    assert_eq!(readable(text), "SystemCallParams { kind: \"file\", input: b\"\\\"/tmp\\\"\", output: Some([0, 0]), at: Some(3) } \
        cores: [0.0, 1.5] ids: [7] none: [] line: b\"hi\\n\"");
}


#[cfg(feature = "reader")]
#[test]
fn current_capture_tools_preserve_records_and_report_real_differences() {
    let source = crate::test_capture::surface();
    let real = source.as_slice();
    let mut original = Vec::new();
    inspect(real, super::super::LIMIT, &mut original).unwrap();
    let needle = (b"route not open".to_vec(), b"route redacted".to_vec());
    let changed = tools::rewrite(real, &[needle.clone()]).unwrap();
    let (head, expected) = trace::read(real, super::super::LIMIT).unwrap();
    let (actual, rows) = trace::read(changed.as_slice(), super::super::LIMIT).unwrap();
    assert_eq!(actual, head);
    let mut expected = expected;
    for row in &mut expected {
        for data in [&mut row.args, &mut row.output] {
            tools::replace(data, &[needle.clone()]).unwrap();
        }
    }
    assert_eq!(rows, expected);
    let mut text = Vec::new();
    inspect(changed.as_slice(), super::super::LIMIT, &mut text).unwrap();
    let expected = String::from_utf8(original).unwrap().replace("route not open", "route redacted");
    assert_eq!(String::from_utf8(text).unwrap(), expected);
    assert!(tools::rewrite(real, &[(b"route not".to_vec(), b"bad".to_vec())]).is_err());
    // A cut after whole records remains cut: rewriting must never add a certifying footer.
    let (header, records) = trace::read(real, super::super::LIMIT).unwrap();
    let mut writer = trace::Writer::corpus(Vec::new(), &header).unwrap();
    for row in &records[..3] { writer.push(row).unwrap(); }
    let cut = writer.unfinished().unwrap();
    let rewritten = tools::rewrite(cut.as_slice(), &[needle]).unwrap();
    assert!(trace::cut(&trace::read(rewritten.as_slice(), super::super::LIMIT).unwrap_err()));
    assert!(tools::rewrite(&real[..3], &[]).is_err(), "a cut header cannot describe a capture");
}

#[test]
fn void_and_raw_text_record_values_are_visible_without_a_false_version_warning() {
    assert_eq!(plain(b"",true), "()");
    assert_eq!(plain(b"socket-name",true), "b\"socket-name\"");
}

/// A link's stream that took over calls another carrier sent (a UDP stream that a host moved to with calls still
/// unanswered) reads their answers as the commands they answer once its `link.carried` records name them; without
/// them the answer is unknown, and a strict walk (privacy review, scrub) refuses the capture.
#[test]
fn answers_to_calls_another_carrier_sent_read_as_their_commands() {
    use messages::api::{Call, Envelope, EnvelopeResult, Outcome, commands::MuxClose};
    let mut result = Vec::new();
    messages::wire::sized(&mut result, |out| Envelope::Result(EnvelopeResult { route: 0, call: 73, outcome: Outcome::Ok(Vec::new()) }).write(out));
    let capture = |carried: bool| {
        let mut writer = crate::Writer::new(Vec::new()).unwrap();
        let open = |stream: &str, kind| crate::Entry { stream: stream.into(), clock: 0, event: Event::Open(crate::Open { kind, ..Default::default() }), error: None };
        writer.push(&open("link", Kind::FRAMES)).unwrap();
        writer.push(&open("link.carried", Kind::RECORDS)).unwrap();
        if carried {
            let args = messages::value::list([0, 73, MuxClose::PART.into(), MuxClose::ID.into()].into_iter().map(messages::value::unsigned).collect()).encoded();
            writer.push(&crate::Entry { stream: "link.carried".into(), clock: 0, event: Event::Record("call".into(), args, Vec::new()), error: None }).unwrap();
        }
        writer.frames("link", 1, true, &result).unwrap();
        writer.finish().unwrap()
    };
    let printed = |bytes: &[u8]| { let mut out = Vec::new(); inspect(bytes, super::super::LIMIT, &mut out).unwrap(); String::from_utf8(out).unwrap() };
    assert!(printed(&capture(true)).contains("in link route=0 call=73 mux.close value=()"));
    assert!(printed(&capture(false)).contains("in link route=0 call=73 unknown value=unknown"));
    let strict = |bytes: &[u8]| walk(bytes, super::super::LIMIT, std::io::sink(), false, &[], true).map(|_| ());
    assert!(strict(&capture(true)).is_ok());
    assert!(strict(&capture(false)).unwrap_err().to_string().contains("unknown or incomplete semantic state"));
}

/// A UDP link's states can stay incomplete by design: its sender streams chunks without acks, a newer value overtakes an
/// older one's chunks, and a capture can end while one is on its way. A capture with a datagram stream (a UDP link)
/// reads such states as they are; the same states on a link without one (an ordered stream) are still refused.
#[test]
fn a_udp_links_superseded_and_unfinished_states_are_not_refused() {
    use messages::api::{self, Envelope, Notify, notify};
    let value = |text: u8| api::PtyValue { update: api::PtyUpdate { state: Some(api::PtyState {
        lines: vec![api::PtyLine { cols: 80, text: vec![text; 3 * state::CHUNK], ..Default::default() }], ..Default::default() }), ..Default::default() }, ..Default::default() };
    let frame = |piece: state::Notify| {
        let notify = Notify::Pty(match piece { state::Notify::Root(v) => notify::Pty::Root(v), state::Notify::Chunk(v) => notify::Pty::Chunk(v),
            state::Notify::Hashes(v) => notify::Pty::Hashes(v), state::Notify::Gone(v) => notify::Pty::Gone(v) });
        let (part, id) = notify.id();
        let mut bytes = Vec::new();
        messages::wire::sized(&mut bytes, |out| Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify: id, data: notify.encoded() }).write(out));
        bytes
    };
    // Version 1 loses its last chunk to version 2, which arrives whole; version 3 is cut by the capture's end.
    let mut sender = state::State::default();
    let mut pieces = Vec::new();
    for (text, keep) in [(b'a', 2), (b'b', usize::MAX), (b'c', 2)] {
        pieces.extend(sender.send(7, &value(text).encoded(), state::Recovery::Ask).into_iter().take(keep));
    }
    let capture = |udp: bool| {
        let mut writer = crate::Writer::new(Vec::new()).unwrap();
        let open = |stream: &str, kind| crate::Entry { stream: stream.into(), clock: 0, event: Event::Open(crate::Open { kind, ..Default::default() }), error: None };
        if udp { writer.push(&open("datagrams", Kind::DATAGRAMS)).unwrap(); }
        writer.push(&open("link", Kind::FRAMES)).unwrap();
        for piece in &pieces { writer.frames("link", 1, true, &frame(piece.clone())).unwrap(); }
        writer.finish().unwrap()
    };
    let strict = |bytes: &[u8]| walk(bytes, super::super::LIMIT, std::io::sink(), false, &[], true).map(|_| ()).map_err(|e| e.to_string());
    assert_eq!(strict(&capture(true)), Ok(()));
    let refused = strict(&capture(false)).unwrap_err();
    assert!(refused.contains("incomplete state") && refused.contains("(\"link\", true, 0, 2, 7)"), "{refused}");
}
