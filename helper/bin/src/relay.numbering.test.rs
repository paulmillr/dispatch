use crate::relay::Table;
use messages::api::{Call, Envelope, EnvelopeCall, EnvelopeCancel, EnvelopeNotify, EnvelopeResult, MuxKey, MuxOpenParams, MuxBackendsState, Notify, Outcome, commands, notify};

fn call(number: u64, object: u32) -> Envelope {
    Envelope::Call(EnvelopeCall { route: 0, call: number, part: commands::MuxOpen::PART,
        command: commands::MuxOpen::ID, params: MuxOpenParams { features: None, object, key: MuxKey::Backends }.encoded() })
}

fn result(number: u64) -> Envelope {
    Envelope::Result(EnvelopeResult { route: 0, call: number, outcome: Outcome::Ok(Vec::new()) })
}

fn state(object: u32) -> Envelope {
    let value = Notify::Mux(notify::Mux::Backends(MuxBackendsState { object, ..Default::default() }));
    let (part, notify) = value.id();
    Envelope::Notify(EnvelopeNotify { route: 0, part, notify, data: value.encoded() })
}

#[test]
fn nested_links_translate_results_notifies_and_cancels() {
    let (mut local, mut ssh) = (Table::<u16>::default(), Table::<u16>::default());
    // Both sources and both hops start at 1. Their local maintenance calls can use the same number too.
    assert_eq!(local.send(1, 0, call(1, 1)).unwrap(), Some(call(1, 1)));
    assert_eq!(local.send(2, 0, call(1, 1)).unwrap(), Some(call(2, 2)));
    assert_eq!(local.send(1, 9, call(1, 1)).unwrap(), Some(call(3, 1)));
    assert_eq!(ssh.send(1, 0, call(1, 1)).unwrap(), Some(call(1, 1)));
    assert_eq!(ssh.send(2, 0, call(1, 1)).unwrap(), Some(call(2, 2)));
    assert_eq!(ssh.send(1, 0, call(2, 2)).unwrap(), Some(call(3, 3)));
    assert_eq!(ssh.send(1, 0, call(3, 1)).unwrap(), Some(call(4, 1)));
    for (wire, incoming, source, owner) in [(4, 3, 1, 9), (3, 2, 2, 0), (1, 1, 1, 0)] {
        assert_eq!(ssh.receive(result(wire)).unwrap(), vec![(1, Some(0), result(incoming))]);
        assert_eq!(local.receive(result(incoming)).unwrap(), vec![(source, Some(owner), result(1))]);
    }
    for (remote, middle, source) in [(1, 1, 1), (3, 2, 2)] {
        assert_eq!(ssh.receive(state(remote)).unwrap(), vec![(1, None, state(middle))]);
        assert_eq!(local.receive(state(middle)).unwrap(), vec![(source, None, state(1))]);
    }
    assert_eq!(ssh.receive(result(2)).unwrap(), vec![(2, Some(0), result(1))]);
    assert_eq!(local.send(2, 0, call(u64::MAX, 1)).unwrap(), Some(call(4, 2)));
    assert_eq!(ssh.send(1, 0, call(4, 2)).unwrap(), Some(call(5, 3)));
    let cancel = |call| Envelope::Cancel(EnvelopeCancel { route: 0, call });
    assert_eq!(local.send(2, 0, cancel(u64::MAX)).unwrap(), Some(cancel(4)));
    assert_eq!(ssh.send(1, 0, cancel(4)).unwrap(), Some(cancel(5)));
    assert_eq!(ssh.receive(result(5)).unwrap(), Vec::new());
    assert_eq!(local.receive(result(4)).unwrap(), Vec::new());
}

/// Each helper owns its object namespace; chat dates, including subagents and list rows, survive every hop.
#[test]
fn nested_links_preserve_chat_dates() {
    use messages::api as api;
    for key in [api::ChatKey::Open(api::ChatKeyOpen { chat: 7 }), api::ChatKey::List] {
        let mut links: [Table<u16>; 3] = std::array::from_fn(|_| Table::default());
        let mut request = Envelope::Call(EnvelopeCall { route: 0, call: 42, part: commands::ChatOpen::PART,
            command: commands::ChatOpen::ID, params: api::ChatOpenParams { object: 91, key: key.clone() }.encoded() });
        for link in &mut links { request = link.send(1, 0, request).unwrap().unwrap(); }
        for time_ms in [None, Some(-1), Some(946684800062), Some(1793012345678)] {
            let value = |object| match &key {
                api::ChatKey::List => Notify::Chat(notify::Chat::List(api::ChatListState { object, version: 1,
                    list: Some(api::ChatList { chats: vec![api::ChatRow { time_ms, ..Default::default() }] }) })),
                _ => Notify::Chat(notify::Chat::Records(api::ChatRecordsState { object, version: 1,
                    records: Some(api::ChatRecords { records: vec![api::ChatRecord { time_ms,
                        tool: Some(api::ChatTool { children: vec![api::ChatRecord { time_ms, ..Default::default() }], ..Default::default() }),
                        ..Default::default() }] }) })),
            };
            let envelope = |object| { let value = value(object); let (part, notify) = value.id();
                Envelope::Notify(EnvelopeNotify { route: 0, part, notify, data: value.encoded() }) };
            let mut received = envelope(1);
            for link in links.iter_mut().rev() {
                let mut messages = link.receive(received).unwrap();
                assert_eq!(messages.len(), 1);
                received = messages.remove(0).2;
            }
            assert_eq!(received, envelope(91));
        }
    }
}

#[test]
fn recovery_results_keep_the_outgoing_object_namespace() {
    use messages::api::{FilesReadParams, FilesReadResult, StateRoot};
    let mut table = Table::<u16>::default();
    let request = |call, object| Envelope::Call(EnvelopeCall { route: 0, call,
        part: commands::FilesRead::PART, command: commands::FilesRead::ID,
        params: FilesReadParams { object, ..Default::default() }.encoded() });
    let result = |call, object| {
        let mut data = Vec::new();
        commands::FilesRead::write_result(&FilesReadResult { root: Some(StateRoot { object, ..Default::default() }), ..Default::default() }, &mut data);
        Envelope::Result(EnvelopeResult { route: 0, call, outcome: Outcome::Ok(data) })
    };
    assert_eq!(table.send(1, 0, request(42, u32::MAX)).unwrap(), Some(request(1, 1)));
    assert_eq!(table.call(1, 9, request(42, 1)).unwrap(), Some(request(2, 1)));
    assert_eq!(table.receive(result(2, 1)).unwrap(), vec![(1, Some(9), result(42, 1))]);
    assert_eq!(table.receive(result(1, 1)).unwrap(), vec![(1, Some(0), result(42, u32::MAX))]);
}

#[test]
fn objectless_events_broadcast_and_disconnect_releases_only_its_source() {
    let mut table = Table::<u16>::default();
    table.send(1, 0, call(1, 1)).unwrap();
    table.send(2, 0, call(1, 1)).unwrap();
    // pty.event may name no terminal: naming none, it is every source's.
    let event = Notify::Pty(notify::Pty::Event(Default::default()));
    let (part, id) = event.id();
    let global = Envelope::Notify(EnvelopeNotify { route: 0, part, notify: id, data: event.encoded() });
    assert_eq!(table.receive(global.clone()).unwrap(), vec![(1, None, global.clone()), (2, None, global.clone())]);
    assert_eq!(table.forget(1), vec![Envelope::Cancel(EnvelopeCancel { route: 0, call: 1 })]);
    assert_eq!(table.receive(state(1)).unwrap(), Vec::new());
    assert_eq!(table.receive(result(1)).unwrap(), Vec::new());
    assert_eq!(table.receive(state(2)).unwrap(), vec![(2, None, state(1))]);
    assert_eq!(table.receive(global.clone()).unwrap(), vec![(2, None, global)]);
    assert_eq!(table.receive(result(2)).unwrap(), vec![(2, Some(0), result(1))]);
}

#[test]
#[cfg(feature = "local")]
fn udp_values_are_translated_after_the_part_reassembles_them() {
    use messages::api::{MuxUpdate, MuxUpdateBackends, MuxValue};
    let mut table = Table::<u16>::default();
    let mut receiver = crate::parts::MuxReceiver::default();
    let mapped = table.send(1, 0, call(1, u32::MAX)).unwrap().unwrap();
    receiver.relay(mapped).unwrap();
    let value = MuxValue { key: MuxKey::Backends, update: MuxUpdate::Backends(MuxUpdateBackends { value: MuxBackendsState { object: 1, version: 1, ..Default::default() } }) };
    let mut sender = state::State::default();
    let mut got = Vec::new();
    for piece in sender.send(1, &value.encoded(), state::Recovery::Ask) {
        let value = match piece {
            state::Notify::Root(p) => Notify::Mux(notify::Mux::Root(p)),
            state::Notify::Chunk(p) => Notify::Mux(notify::Mux::Chunk(p)),
            other => panic!("initial state: {other:?}"),
        };
        let (part, notify) = value.id();
        let envelope = Envelope::Notify(EnvelopeNotify { route: 0, part, notify, data: value.encoded() });
        for whole in receiver.heard(0, envelope, |_, _, _| 9) {
            got.extend(table.receive(whole).unwrap());
        }
    }
    let expected = Notify::Mux(notify::Mux::Backends(MuxBackendsState { object: u32::MAX, version: 1, ..Default::default() }));
    let (part, notify) = expected.id();
    assert_eq!(got, vec![(1, None, Envelope::Notify(EnvelopeNotify { route: 0, part, notify, data: expected.encoded() }))]);
}

/// A closed object's number is forgotten once its close is answered: the table keeps only open objects (one entry per
/// open stayed for the link's life), an open of the same object again gets a new number, and what comes later for the
/// old one reaches nobody.
#[test]
fn a_closed_objects_number_is_forgotten_once_its_close_is_answered() {
    let mut link = Table::<u16>::default();
    let close = |number: u64, object: u32| Envelope::Call(EnvelopeCall { route: 0, call: number, part: commands::MuxClose::PART,
        command: commands::MuxClose::ID, params: messages::api::MuxCloseParams { object }.encoded() });
    for object in 1..=100 {
        let opened = link.send(1, 0, call(u64::from(object) * 2, object)).unwrap().unwrap();
        let Envelope::Call(opened) = opened else { panic!("a call") };
        assert_eq!(link.receive(result(opened.call)).unwrap().len(), 1);
        let Some(Envelope::Call(closing)) = link.send(1, 0, close(u64::from(object) * 2 + 1, object)).unwrap() else { panic!("a call") };
        // Until its close is answered, its number still finds its object.
        assert_eq!(link.receive(state(object)).unwrap(), vec![(1, None, state(object))]);
        assert_eq!(link.receive(result(closing.call)).unwrap().len(), 1);
        assert_eq!(link.receive(state(object)).unwrap(), Vec::new(), "a closed object's number reaches nobody");
    }
    assert_eq!(link.sizes(), [0, 0, 0, 0]);
    // The same object opened again: a number of its own.
    assert_eq!(link.send(1, 0, call(1_000, 1)).unwrap(), Some(call(201, 101)));
}

/// A notification about an object reaches only that object's owner: one whose object reference is missing (a cut
/// payload, an empty one) or which this version does not know is nobody's, never every source's; one that may name no
/// object still goes to every source.
#[test]
fn object_notifications_without_their_object_or_unknown_ones_reach_no_source() {
    let mut table = Table::<u16>::default();
    assert_eq!(table.send(1, 0, call(1, 1)).unwrap(), Some(call(1, 1)));
    assert_eq!(table.send(2, 0, call(1, 1)).unwrap(), Some(call(2, 2)));
    assert_eq!(table.receive(result(1)).unwrap().len(), 1);
    assert_eq!(table.receive(result(2)).unwrap().len(), 1);
    // Its owner hears it.
    assert_eq!(table.receive(state(2)).unwrap(), vec![(2, None, state(1))]);
    let Envelope::Notify(whole) = state(2) else { unreachable!() };
    for data in [Vec::new(), vec![0]] {
        let cut = Envelope::Notify(EnvelopeNotify { data, ..whole.clone() });
        assert_eq!(table.receive(cut).unwrap_or_default(), Vec::new(), "a mux.backends without its object");
    }
    let unknown = Envelope::Notify(EnvelopeNotify { notify: u16::MAX, ..whole.clone() });
    assert_eq!(table.receive(unknown.clone()).unwrap(), Vec::new(), "a notification this version does not know, among two sources");
    // With one source it can only be that one's (a newer host's part, passed on as it came).
    let mut single = Table::<u16>::default();
    single.send(4, 0, call(1, 1)).unwrap();
    assert_eq!(single.receive(unknown.clone()).unwrap(), vec![(4, None, unknown)]);
    // One that may name no object (pty.event's is optional): naming none, every source's.
    let event = Notify::Pty(notify::Pty::Event(Default::default()));
    let (part, id) = event.id();
    let event = Envelope::Notify(EnvelopeNotify { route: 0, part, notify: id, data: event.encoded() });
    let mut sources = table.receive(event.clone()).unwrap().into_iter().map(|(source, ..)| source).collect::<Vec<_>>();
    sources.sort();
    assert_eq!(sources, vec![1, 2]);
}

/// A result whose object reference is missing does not read (`objects_mut` rejects it): it is never passed on with
/// object 0 untranslated.
#[test]
fn a_required_object_reference_missing_from_a_payload_does_not_read() {
    use messages::api::{MuxBackendsState, Notify};
    let whole = MuxBackendsState { object: 5, ..Default::default() };
    let mut bytes = Vec::new();
    whole.write(&mut bytes);
    let (part, id) = Notify::Mux(notify::Mux::Backends(whole)).id();
    let mut seen = Vec::new();
    assert!(Notify::objects(part, id, &bytes, &mut |object| seen.push(object)).is_some());
    assert_eq!(seen, vec![5]);
    assert_eq!(Notify::objects(part, id, &[], &mut |_| panic!("no object to visit")), None);
    assert_eq!(messages::api::Notify::object_scoped(part, id), Some(true));
    assert_eq!(messages::api::Notify::object_scoped(part, u16::MAX), None);
}
