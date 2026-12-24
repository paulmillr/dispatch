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

/// A route a reconnect moved onto this link: a state's earlier versions came over the other carrier, so this one's
/// changed chunks are all it carries, and the receiver completes each version from the chunks it already held. Its
/// have-set naming the version's root with every chunk held acknowledges that version whole; without one, or with one
/// for another root, the same states are refused as before.
#[test]
fn states_the_receiver_acknowledges_whole_are_complete_without_every_chunk() {
    use messages::api::{self, Call, Envelope, Notify, commands::PtyHave, notify};
    let value = |text: u8| api::PtyValue { update: api::PtyUpdate { state: Some(api::PtyState {
        lines: vec![api::PtyLine { cols: 80, text: [vec![text; state::CHUNK], vec![b'z'; 2 * state::CHUNK]].concat(), ..Default::default() }],
        ..Default::default() }), ..Default::default() }, ..Default::default() };
    let notify = |piece: state::Notify| {
        let notify = Notify::Pty(match piece { state::Notify::Root(v) => notify::Pty::Root(v), state::Notify::Chunk(v) => notify::Pty::Chunk(v),
            state::Notify::Hashes(v) => notify::Pty::Hashes(v), state::Notify::Gone(v) => notify::Pty::Gone(v) });
        let (part, id) = notify.id();
        let mut bytes = Vec::new();
        messages::wire::sized(&mut bytes, |out| Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify: id, data: notify.encoded() }).write(out));
        bytes
    };
    let have = |call: u64, command: state::Command| {
        let state::Command::Have(params) = command else { panic!("a have-set") };
        let mut bytes = Vec::new();
        messages::wire::sized(&mut bytes, |out| Envelope::Call(api::EnvelopeCall { route: 0, call, part: PtyHave::PART, command: PtyHave::ID, params: params.encoded() }).write(out));
        bytes
    };
    // Version 1 over the other carrier, whole; versions 2 and 3 change only their first chunk, over this link.
    let (mut sender, mut receiver) = (state::State::default(), state::Replica::default());
    for piece in sender.send(7, &value(b'a').encoded(), state::Recovery::Ask) { receiver.apply(piece); }
    let stale = receiver.have(7);
    let mut versions = Vec::new();
    for text in [b'b', b'c'] {
        let pieces = sender.send(7, &value(text).encoded(), state::Recovery::Ask);
        assert!(pieces.iter().filter(|piece| matches!(piece, state::Notify::Chunk(_))).count() < 3, "only the changed chunk goes");
        for piece in &pieces { receiver.apply(piece.clone()); }
        assert!(receiver.complete());
        versions.push((pieces, receiver.have(7)));
    }
    let capture = |acks: &[Option<&state::Command>]| {
        let mut writer = crate::Writer::new(Vec::new()).unwrap();
        writer.push(&crate::Entry { stream: "link".into(), clock: 0, event: Event::Open(crate::Open { kind: Kind::FRAMES, ..Default::default() }), error: None }).unwrap();
        for ((pieces, _), ack) in versions.iter().zip(acks) {
            for piece in pieces { writer.frames("link", 1, true, &notify(piece.clone())).unwrap(); }
            if let Some(ack) = ack { writer.frames("link", 1, false, &have(1, (*ack).clone())).unwrap(); }
        }
        writer.finish().unwrap()
    };
    let strict = |bytes: &[u8]| walk(bytes, super::super::LIMIT, std::io::sink(), false, &[], true).map(|_| ()).map_err(|e| e.to_string());
    assert_eq!(strict(&capture(&[Some(&versions[0].1), Some(&versions[1].1)])), Ok(()));
    let refused = strict(&capture(&[None, Some(&versions[1].1)])).unwrap_err();
    assert!(refused.contains("superseded incomplete state") && refused.contains("(\"link\", true, 0, 2, 7)"), "{refused}");
    let refused = strict(&capture(&[Some(&stale), Some(&versions[1].1)])).unwrap_err();
    assert!(refused.contains("superseded incomplete state"), "{refused}");
    let refused = strict(&capture(&[Some(&versions[0].1), None])).unwrap_err();
    assert!(refused.contains("incomplete state"), "{refused}");
}

/// A files read the reader released before its state's last chunk (it had what it read from chunks it held, another
/// read of the same file having brought them): the sender stops streaming a released read, so the state ends short and
/// no have-set acknowledges it. Released, it is settled; the same state with no release (nobody done with it, nobody
/// acknowledging it) is still refused.
#[test]
fn a_files_read_released_before_its_last_chunk_is_settled() {
    use messages::api::{self, Call, Envelope, Notify, commands::{FilesRead, FilesRelease}, notify};
    let mut sender = state::State::default();
    let pieces = sender.send(7, &vec![b'f'; 3 * state::CHUNK], state::Recovery::Ask);
    let root = pieces.iter().find_map(|piece| match piece { state::Notify::Root(root) => Some(root.clone()), _ => None }).unwrap();
    let sized = |envelope: Envelope| { let mut bytes = Vec::new(); messages::wire::sized(&mut bytes, |out| envelope.write(out)); bytes };
    let read = sized(Envelope::Call(api::EnvelopeCall { route: 0, call: 5, part: FilesRead::PART, command: FilesRead::ID,
        params: api::FilesReadParams { object: 7, path: b"/fixture/file".to_vec(), ..Default::default() }.encoded() }));
    let mut answer = Vec::new();
    FilesRead::write_result(&api::FilesReadResult { path: b"/fixture/file".to_vec(), root: Some(root), size: 3 * state::CHUNK as u64, lease: Some(3), ..Default::default() }, &mut answer);
    let answer = sized(Envelope::Result(api::EnvelopeResult { route: 0, call: 5, outcome: api::Outcome::Ok(answer) }));
    let release = sized(Envelope::Call(api::EnvelopeCall { route: 0, call: 6, part: FilesRelease::PART, command: FilesRelease::ID,
        params: api::FilesReleaseParams { path: b"/fixture/file".to_vec(), lease: Some(3) }.encoded() }));
    let capture = |released: bool| {
        let mut writer = crate::Writer::new(Vec::new()).unwrap();
        writer.push(&crate::Entry { stream: "link".into(), clock: 0, event: Event::Open(crate::Open { kind: Kind::FRAMES, ..Default::default() }), error: None }).unwrap();
        writer.frames("link", 1, false, &read).unwrap();
        writer.frames("link", 1, true, &answer).unwrap();
        // Every piece but the last chunk.
        for piece in &pieces[..pieces.len() - 1] {
            let notify = Notify::Files(match piece.clone() { state::Notify::Root(v) => notify::Files::Root(v), state::Notify::Chunk(v) => notify::Files::Chunk(v),
                state::Notify::Hashes(v) => notify::Files::Hashes(v), state::Notify::Gone(v) => notify::Files::Gone(v) });
            let (part, id) = notify.id();
            writer.frames("link", 1, true, &sized(Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify: id, data: notify.encoded() }))).unwrap();
        }
        if released { writer.frames("link", 1, false, &release).unwrap(); }
        writer.finish().unwrap()
    };
    let strict = |bytes: &[u8]| walk(bytes, super::super::LIMIT, std::io::sink(), false, &[], true).map(|_| ()).map_err(|e| e.to_string());
    assert_eq!(strict(&capture(true)), Ok(()));
    let refused = strict(&capture(false)).unwrap_err();
    assert!(refused.contains("incomplete state") && refused.contains("(\"link\", true, 0, 4, 7)"), "{refused}");
}
