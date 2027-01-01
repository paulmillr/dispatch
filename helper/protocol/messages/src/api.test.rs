//! The parts' generated code on the made-up example part (fixtures/example), carried in the envelope: every command,
//! result and notification constructed in code, written and read back equal.

#[allow(dead_code)]
mod example {
    include!(concat!(env!("OUT_DIR"), "/example.rs"));
}

use crate::api::{Envelope, EnvelopeCall, EnvelopeCancel, EnvelopeNotify, EnvelopeResult, Outcome};
use example::{Call, Command, ExampleColor, ExampleEcho, ExampleEmpty, ExampleTick, Notify, commands, notify};

#[allow(dead_code)]
mod objects { include!(concat!(env!("OUT_DIR"), "/objects.rs")); }

#[test]
fn object_accessors_follow_types_through_optional_list_union_and_recursion() {
    use objects::{ExampleBranch, ExampleLeaf, ExampleObjects, ExamplePair};
    let v = ExampleObjects { direct: 1, optional: Some(2), list: vec![3, 4],
        nested: vec![None, Some(ExampleLeaf { reference: 5, label: "kept".into() })],
        branch: ExampleBranch::List(vec![Some(6), None]), children: vec![ExampleObjects { direct: 7, ..Default::default() }],
        fixed: vec![ExamplePair { reference: 8, stamp: 9 }] };
    let mut bytes = v.encoded();
    bytes.extend([0xfd, 0xff]); // An unknown writer tail must survive a forwarding hop.
    let mut seen = Vec::new();
    ExampleObjects::objects(&bytes, &mut |v| seen.push(v)).unwrap();
    assert_eq!(seen, [1, 2, 3, 4, 5, 6, 7, 8]);
    let mapped = ExampleObjects::objects_mut(&bytes, &mut |v| v + 128).unwrap();
    assert_eq!(ExampleObjects::objects_mut(&mapped, &mut |v| v - 128), Some(bytes.clone()));
    type Map = fn(u16, u16, &[u8], &mut dyn FnMut(u32) -> u32) -> Option<Vec<u8>>;
    type Read = fn(u16, u16, &[u8], &mut dyn FnMut(u32)) -> Option<()>;
    let accessors: [(Map, Read); 3] = [
        (objects::Command::objects_mut, objects::Command::objects),
        (objects::Command::result_objects_mut, objects::Command::result_objects),
        (objects::Notify::objects_mut, objects::Notify::objects),
    ];
    for (map, read) in accessors {
        let mut seen = Vec::new();
        read(1, 0, &bytes, &mut |v| seen.push(v)).unwrap();
        assert_eq!(seen, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(map(1, 0, &bytes, &mut |v| v + 128), Some(mapped.clone()));
    }
    // A message without its required object reference is cut, not older (codegen objects.rs `requires`): its default
    // would name object 0, so it is malformed.
    assert_eq!(ExampleObjects::objects_mut(&[], &mut |_| panic!("absent field")), None);
    assert_eq!(ExampleObjects::objects_mut(&[0x80], &mut |v| v), None);
}

#[allow(dead_code)]
mod clocks { include!(concat!(env!("OUT_DIR"), "/clocks.rs")); }

/// Clock fields (`clock: true`) are found through optional, list, union, recursion and fixed structs; every other value
/// (an unmarked u64 too) and an unknown writer tail stay as they were; each clock stays in its own range.
#[test]
fn clock_accessors_shift_every_marked_field_and_nothing_else() {
    use clocks::{ExampleClocks, ExampleMoment, ExampleStamp, ExampleTick};
    let stamp = |when: Option<i64>| ExampleStamp { when, label: "kept".into() };
    let make = |shift: i64| ExampleClocks {
        at: -5 + shift, maybe: Some(6 + shift), since: (7 + shift).max(0) as u64, count: 1000,
        nested: vec![None, Some(stamp(Some(8 + shift))), Some(stamp(None))],
        branch: ExampleMoment::Stamp(stamp(Some(9 + shift))),
        children: vec![ExampleClocks { at: 10 + shift, since: shift.max(0) as u64, branch: ExampleMoment::Plain(vec![2000]), ..Default::default() }],
        fixed: vec![ExampleTick { when: (11 + shift) as i32, count: 3000 }],
    };
    let tail = |v: ExampleClocks| [v.encoded(), vec![0xfd, 0xff]].concat(); // An unknown writer tail survives a hop.
    let bytes = tail(make(0));
    let mut seen = Vec::new();
    ExampleClocks::clocks(&bytes, &mut |v| seen.push(v)).unwrap();
    assert_eq!(seen, [-5, 6, 7, 8, 9, 10, 0, 11]);
    assert_eq!(ExampleClocks::clocks_mut(&bytes, &mut |v| v + 100), Some(tail(make(100))));
    type Map = fn(u16, u16, &[u8], &mut dyn FnMut(i64) -> i64) -> Option<Vec<u8>>;
    for map in [clocks::Command::clocks_mut as Map, clocks::Command::result_clocks_mut, clocks::Notify::clocks_mut] {
        assert_eq!(map(1, 0, &bytes, &mut |v| v + 100), Some(tail(make(100))));
    }
    // Shifted before the start: an unsigned clock says the earliest it can, a signed one goes negative.
    assert_eq!(ExampleClocks::clocks_mut(&bytes, &mut |v| v - 20), Some(tail(make(-20))));
    assert_eq!(ExampleClocks::clocks_mut(&[], &mut |_| panic!("absent field")), Some(Vec::new()));
    assert_eq!(ExampleClocks::clocks_mut(&[0x80], &mut |v| v), None);
}

/// Chat dates are external data, including nested subagent records; protocol clocks cannot change them.
#[test]
fn chat_dates_survive_protocol_clock_mapping() {
    use crate::api;
    for time_ms in [None, Some(-1), Some(946684800062), Some(1793012345678)] {
        let record = api::ChatRecord { time_ms, tool: Some(api::ChatTool {
            children: vec![api::ChatRecord { time_ms, ..Default::default() }], ..Default::default()
        }), ..Default::default() };
        for value in [
            api::Notify::Chat(api::notify::Chat::Records(api::ChatRecordsState { object: 7, version: 1,
                records: Some(api::ChatRecords { records: vec![record] }) })),
            api::Notify::Chat(api::notify::Chat::List(api::ChatListState { object: 8, version: 2,
                list: Some(api::ChatList { chats: vec![api::ChatRow { time_ms, ..Default::default() }] }) })),
        ] {
            let (part, notify) = value.id();
            let bytes = value.encoded();
            for start in [1000, 946684800000, 1793012000000] {
                assert_eq!(api::Notify::clocks_mut(part, notify, &bytes, &mut |time| time - start), Some(bytes.clone()));
            }
        }
    }
}

fn result<C: Call>(v: &C::Result) -> Vec<u8> {
    let mut out = Vec::new();
    C::write_result(v, &mut out);
    out
}

/// Each command called on route 2 (the second also cancelled) and answered; one this version does not know, answered
/// unsupported; a failed call; each notification.
pub(super) fn envelopes() -> Vec<Envelope> {
    let echo = ExampleEcho { text: "héllo".into(), times: u32::MAX, tags: vec!["a".into(), String::new()], color: Some(ExampleColor::GREEN) };
    let calls = [
        (commands::ExampleEcho::command(echo.clone()), result::<commands::ExampleEcho>(&echo)),
        (commands::ExampleStop::command(ExampleEmpty::default()), result::<commands::ExampleStop>(&())),
        (commands::OtherPing::command(ExampleEmpty::default()), result::<commands::OtherPing>(&(1 << 40))),
    ];
    let notifies = [
        Notify::Example(notify::Example::Tick(ExampleTick { at: 0, colors: vec![ExampleColor::RED, ExampleColor(7)], data: vec![0, 255], file: vec![b'/'; 4096], names: Some(vec![vec![b'n'; 255], Vec::new()]) })),
        Notify::Example(notify::Example::Count(u64::MAX)),
        Notify::Other(notify::Other::Names(vec!["x".into(), "y".into()])),
    ];
    let mut out = Vec::new();
    for (call, (command, data)) in (1..).zip(calls) {
        let (part, id) = command.id();
        out.push(Envelope::Call(EnvelopeCall { route: 2, call, part, command: id, params: command.encoded() }));
        if call == 2 {
            out.push(Envelope::Cancel(EnvelopeCancel { route: 2, call }));
        }
        out.push(Envelope::Result(EnvelopeResult { route: 2, call, outcome: Outcome::Ok(data) }));
    }
    out.push(Envelope::Call(EnvelopeCall { route: 0, call: 1, part: 9, command: 99, params: vec![1] }));
    out.push(Envelope::Result(EnvelopeResult { route: 0, call: 1, outcome: Outcome::Unsupported }));
    out.push(Envelope::Result(EnvelopeResult { route: 0, call: 2, outcome: Outcome::Error("gone".into()) }));
    for notify in notifies {
        let (part, id) = notify.id();
        out.push(Envelope::Notify(EnvelopeNotify { route: 0, part, notify: id, data: notify.encoded() }));
    }
    out
}

/// What an envelope carries, read back: the command, the result (by the call's command) or the notification.
#[derive(Debug, PartialEq)]
enum Carried {
    Command(Command),
    Echo(ExampleEcho),
    Stop(()),
    Ping(u64),
    Notify(Notify),
    None,
}

fn carried(envelopes: &[Envelope]) -> Vec<Carried> {
    let mut calls = std::collections::BTreeMap::new();
    envelopes.iter().map(|e| match e {
        Envelope::Call(c) => {
            calls.insert((c.route, c.call), (c.part, c.command));
            Command::read(c.part, c.command, &c.params).map_or(Carried::None, Carried::Command)
        }
        Envelope::Result(EnvelopeResult { route, call, outcome: Outcome::Ok(data) }) => match calls[&(*route, *call)] {
            (9, 0) => Carried::Echo(commands::ExampleEcho::read_result(data).unwrap()),
            (9, 1) => Carried::Stop(commands::ExampleStop::read_result(data).unwrap()),
            (3, 0) => Carried::Ping(commands::OtherPing::read_result(data).unwrap()),
            other => unreachable!("no command {other:?} in the example"),
        },
        Envelope::Notify(n) => Carried::Notify(Notify::read(n.part, n.notify, &n.data).unwrap()),
        _ => Carried::None,
    }).collect()
}

#[test]
fn example() {
    let envelopes = envelopes();
    let mut stream = Vec::new();
    for e in &envelopes {
        crate::wire::sized(&mut stream, |out| e.write(out));
    }
    let mut cursor = crate::wire::Cursor::new(&stream);
    let read: Vec<Envelope> = std::iter::from_fn(|| cursor.more().then(|| Envelope::decode(cursor.bytes().unwrap()).unwrap())).collect();
    assert_eq!(read, envelopes);
    // `path` and `name` fail fast past their maximum.
    let tick = |file: usize, name: usize| ExampleTick { file: vec![b'/'; file], names: Some(vec![vec![b'n'; name]]), ..ExampleTick::default() }.encoded();
    assert_eq!([tick(4096, 255), tick(4097, 255), tick(4096, 256)].map(|b| ExampleTick::decode(&b).is_some()), [true, false, false]);
    assert_eq!([commands::ExampleEcho::KEY, commands::ExampleStop::KEY, commands::OtherPing::KEY], [Some(&["text", "color"][..]), Some(&[]), None]);
    let echo = ExampleEcho { text: "héllo".into(), times: u32::MAX, tags: vec!["a".into(), String::new()], color: Some(ExampleColor::GREEN) };
    assert_eq!(carried(&read), vec![
        Carried::Command(commands::ExampleEcho::command(echo.clone())),
        Carried::Echo(echo),
        Carried::Command(commands::ExampleStop::command(ExampleEmpty::default())),
        Carried::None,
        Carried::Stop(()),
        Carried::Command(commands::OtherPing::command(ExampleEmpty::default())),
        Carried::Ping(1 << 40),
        Carried::None,
        Carried::None,
        Carried::None,
        Carried::Notify(Notify::Example(notify::Example::Tick(ExampleTick { at: 0, colors: vec![ExampleColor::RED, ExampleColor(7)], data: vec![0, 255], file: vec![b'/'; 4096], names: Some(vec![vec![b'n'; 255], Vec::new()]) }))),
        Carried::Notify(Notify::Example(notify::Example::Count(u64::MAX))),
        Carried::Notify(Notify::Other(notify::Other::Names(vec!["x".into(), "y".into()]))),
    ]);
}

/// A keyed command's key is its declared fields' bytes (two resizes of one node share it, another node's differs); a
/// strict command has none; a call-number field is renumbered with every other byte kept, an unknown writer tail too.
#[test]
fn keys_and_call_numbers_follow_the_definitions() {
    use crate::api::{self as api, Call};
    let resize = |node, cols| api::MuxResizeParams { node, cols, rows: 24 }.encoded();
    let key = |bytes: &[u8]| api::Command::key(api::commands::MuxResize::PART, api::commands::MuxResize::ID, bytes);
    let trust = api::SshTrustParams { open: 7, host: "host".into(), port: 22, ..Default::default() };
    let mut bytes = trust.encoded();
    bytes.extend([0xfd, 0xff]);
    let renumbered = api::Command::calls_mut(api::commands::SshTrust::PART, api::commands::SshTrust::ID, &bytes, &mut |n| n + 100).unwrap();
    let mut expected = api::SshTrustParams { open: 107, ..trust.clone() }.encoded();
    expected.extend([0xfd, 0xff]);
    assert_eq!((key(&resize(3, 80)) == key(&resize(3, 120)), key(&resize(3, 80)) == key(&resize(4, 80)), key(&resize(3, 80)).is_some(),
        api::Command::key(api::commands::SshClose::PART, api::commands::SshClose::ID, &api::SshRoute { route: 1, ..Default::default() }.encoded()), renumbered),
        (true, false, true, None, expected));
}

/// The Swift package's committed files are what the definitions generate: a hand edit, or a definition change whose
/// files were not written back, fails here (the build script does not rerun on them: they are its output).
#[test]
fn committed_swift_is_what_the_definitions_generate() {
    let swift = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../swift");
    let wire_dir = swift.join("Sources/DispatchWire");
    let wire_out = std::path::Path::new(env!("OUT_DIR")).join("dispatch_wire");
    let expected: std::collections::BTreeSet<String> = include_str!(concat!(env!("OUT_DIR"), "/dispatch_wire_manifest.txt"))
        .lines()
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect();
    if wire_dir.is_dir() {
        for file in &expected {
            let path = wire_dir.join(file);
            let generated = std::fs::read_to_string(wire_out.join(file)).unwrap();
            let committed = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("missing {}: {e}", path.display()));
            assert!(committed == generated, "{} is not what the definitions generate (they are in {}): put that copy back", path.display(), wire_out.display());
        }
        for entry in std::fs::read_dir(&wire_dir).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            if (name == "Api.swift" || name.starts_with("Api+")) && name.ends_with(".swift") {
                assert!(expected.contains(&name), "unexpected stale generated file in {}: {name}", wire_dir.display());
            }
        }
    }
    let example = swift.join("Tests/DispatchWireTests/Example.swift");
    if let Ok(committed) = std::fs::read_to_string(&example) {
        let generated = include_str!(concat!(env!("OUT_DIR"), "/Example.swift"));
        assert!(committed == generated, "{} is not what the definitions generate (they are in {}): put that copy back", example.display(), env!("OUT_DIR"));
    }
}


/// Writers include every declared field, including absent optional values; readers still default missing tails.
#[test]
fn writers_emit_default_fields_and_readers_accept_missing_tails() {
    use crate::api::UdpOpenParams;
    let bytes = UdpOpenParams::default().encoded();
    let mut cursor = crate::wire::Cursor::new(&bytes);
    assert_eq!(cursor.varint(), Some(0)); // client: None
    assert_eq!(cursor.varint(), Some(0)); // network_timeout: None, explicitly written
    assert!(!cursor.more());
    let mut missing_tail = Vec::new();
    crate::wire::optional::<String>(&mut missing_tail, &None, |out, value| crate::wire::bytes(out, value.as_bytes()));
    assert_eq!(UdpOpenParams::decode(&missing_tail), Some(UdpOpenParams::default()));
}

/// A chat without subagents keeps the bytes it had before `subagents`, and so its state's hash and every recording of it.
#[test]
fn an_omitted_list_is_written_only_when_it_holds_something() {
    use crate::api::{ChatSubagent, ChatValue};
    let none = ChatValue { harness: "Grok".into(), ..Default::default() }.encoded();
    let one = ChatValue { harness: "Grok".into(), subagents: vec![ChatSubagent { id: "a".into(), kind: "explore".into(), tokens: Some(180), ..Default::default() }], ..Default::default() };
    let bytes = one.encoded();
    assert!(bytes.starts_with(&none) && bytes[none.len()] == 1, "its count is the first byte past the value without it");
    assert_eq!(none.last(), Some(&0), "shells, which is always written");
    assert_eq!((ChatValue::decode(&bytes), ChatValue::decode(&none).map(|value| value.subagents)), (Some(one), Some(Vec::new())));
}
