use super::*;
use crate::{Frame, Header, Line, LogHeader, LogKind, TermFrame, ValueHeader};

/// Independently based source bundles pack exactly as one direct packet, across routes and full-width objects.
#[test]
fn independent_bundles_share_packet_bases() {
    let (mut packer, mut direct, mut actual, mut expected) = (Packer::default(), Packer::default(), Vec::new(), Vec::new());
    for (index, unit) in units().into_iter().enumerate() {
        let route = [4, 0, 9, 9, 0, 4][index];
        let write = |packer: &mut Packer, out: &mut Vec<u8>| {
            packer.route(out, route);
            let header = packer.unit(out, &unit);
            Frame::Row(header, Line::default()).write(out);
            Frame::Transfer(
                crate::StreamHeader { object: packer.object(unit.key.object), kind: Default::default(), offset: unit.version, length: 0 },
                crate::Transfer { data: unit.key.id.to_le_bytes().to_vec() },
            ).write(out);
        };
        let mut source = Vec::new();
        write(&mut Packer::default(), &mut source);
        write(&mut direct, &mut expected);
        packer.append(&mut actual, &source).unwrap();
    }
    assert_eq!(actual, expected);
}

fn key(object: u64, namespace: Namespace, id: u64) -> Key {
    Key { object, namespace, id }
}

/// A captured checkpoint travels with its absolute unit through packing and relays, including unchanged versions.
#[test]
fn input_checkpoints() {
    let writes=[None,Some(crate::InputCheckpoint { position:0,source:0 }),
        Some(crate::InputCheckpoint { position:11,source:7 }),Some(crate::InputCheckpoint { position:u64::MAX,source:u64::MAX })];
    let expected:Vec<_>=writes.into_iter().map(|writes|Unit { writes,input:Some(0),..units()[0].clone() }).collect();
    let mut selected=Context { target:900,input:Some(777),writes:Some(crate::InputCheckpoint { position:41,source:7 }),age:99,..Default::default() };
    let mut bytes=Vec::new();
    for unit in &expected { let header=selected.write(&mut bytes,unit); Frame::TermFrame(header,TermFrame::default()).write(&mut bytes); }
    let mut actual=Vec::new();
    for bytes in [bytes.clone(),repack(&bytes).unwrap()] {
        let mut context=Context::default(); let mut units=Vec::new();
        for frame in crate::frames(&bytes) {
            match frame.unwrap() {
                Frame::Base(base)=>context.base(&base),
                Frame::TermFrame(header,_)=>units.push(context.unit(&header).unwrap()),
                other=>panic!("{other:?}"),
            }
        }
        actual.push(units);
    }
    assert_eq!((actual,selected.target,selected.input,selected.writes,selected.age),
        (vec![expected.clone(),expected],900,Some(777),Some(crate::InputCheckpoint { position:41,source:7 }),99));
}

/// Units of two objects (pane ids far apart), children in runs with gaps and in two namespaces, versions behind the
/// unit's own: as a writer packs them and a reader resolves them.
fn units() -> Vec<Unit> {
    let (a, b) = (562_949_953_421_320, 562_949_953_421_999);
    let rows = |object, ids: &[u64], version: u64| ids.iter().map(|id| (key(object, Namespace::ROW, *id), version)).collect::<Vec<_>>();
    vec![
        Unit { key: key(a, Namespace::TERM_FRAME, 0), version: 9_000_000, children: vec![(key(a, Namespace::LAYOUT, 0), 8_999_990), (key(a, Namespace::LAYOUT, 1), 8_999_990), (key(a, Namespace::META, 0), 7)], input: Some(300),writes:None },
        Unit { key: key(a, Namespace::LAYOUT, 0), version: 8_999_990, children: [rows(a, &[1000, 1001, 1002, 1010, 999], 8_999_990), vec![(key(a, Namespace::PLACEMENT, 3), 5)], rows(a, &[1011], 1)].concat(), input: None,writes:None },
        Unit { key: key(a, Namespace::ROW, 1000), version: 8_999_990, children: vec![], input: None,writes:None },
        Unit { key: key(b, Namespace::ROW, 77), version: 3, children: vec![], input: None,writes:None },
        Unit { key: key(a, Namespace::ROW, 1001), version: 8_999_990, children: vec![], input: None,writes:None },
        Unit { key: key(b, Namespace::NODE, u64::MAX), version: u64::MAX, children: vec![(key(b, Namespace::NODE, 0), 0)], input: None,writes:None },
    ]
}

/// What a writer packs, a reader resolves back: bases written once per (object, namespace) in the packet.
#[test]
fn round_trip() {
    let (mut packer, mut out, mut headers) = (Packer::default(), Vec::new(), Vec::new());
    packer.route(&mut out, 4);
    for u in units() {
        let h = packer.unit(&mut out, &u);
        Frame::Row(h.clone(), Line::default()).write(&mut out);
        headers.push(h);
    }
    let (mut context, mut back) = (Context::default(), Vec::new());
    for f in crate::frames(&out) {
        match f.unwrap() {
            Frame::Route(r) => context.route(&r),
            Frame::Base(b) => context.base(&b),
            Frame::Row(h, _) => back.push(context.unit(&h).unwrap()),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!((context.route, back), (4, units()));
    // A unit's children: a run per stretch of consecutive ids, a version run per stretch of equal versions.
    let runs = |g: &ChildGroup| (g.namespace, g.ids.iter().map(|r| (r.start, r.count)).collect::<Vec<_>>(), g.versions.iter().map(|r| (r.back, r.count)).collect::<Vec<_>>());
    assert_eq!(
        headers[1].children.iter().map(runs).collect::<Vec<_>>(),
        [(Namespace::ROW, vec![(0, 3), (7, 1), (-12, 1)], vec![(0, 5)]), (Namespace::PLACEMENT, vec![(3, 1)], vec![(8_999_985, 1)]), (Namespace::ROW, vec![(11, 1)], vec![(8_999_989, 1)])]
    );
}

/// Children that do not resolve: a group whose id and version runs count different totals, more than CHILDREN.
#[test]
fn refused() {
    let group = |ids: u64, versions: u64| ChildGroup { namespace: Namespace::ROW, ids: vec![IdRun { start: 0, count: ids }], versions: vec![VersionRun { back: 0, count: versions }] };
    let unit = |children| UnitHeader { children, ..Default::default() };
    let context = Context::default();
    assert_eq!(context.unit(&unit(vec![group(2, 1)])), None);
    assert_eq!(context.unit(&unit(vec![group(CHILDREN, CHILDREN), group(1, 1)])), None);
    assert_eq!(context.unit(&unit(vec![group(u64::MAX, u64::MAX), group(2, 2)])), None);
    assert_eq!(context.unit(&unit(vec![group(CHILDREN, CHILDREN)])).map(|u| u.children.len()), Some(CHILDREN as usize));
}

/// A relay's repacked body resolves to what the original did: every unit (of a known type or not), log item and value
/// at the same absolute keys and objects, the header bytes it does not know and the bodies unchanged.
#[test]
fn repacked() {
    let (mut packer, mut out) = (Packer::default(), Vec::new());
    let tail = [9u8, 8, 7];
    for (i, u) in units().into_iter().enumerate() {
        // A packer per unit: bases written again (at other ids and versions) before each, as the relay will not.
        packer = Packer::default();
        let mut header = Vec::new();
        packer.unit(&mut out, &u).write(&mut header);
        header.extend(tail);
        // Every other one a unit type no version knows (kept by its header).
        out.push(if i % 2 == 0 { 32 } else { 100 });
        wire::sized(&mut out, |out| {
            wire::bytes(out, &header);
            TermFrame { cols: i as u16, ..Default::default() }.write(out);
        });
    }
    Frame::Events(LogHeader { object: packer.object(562_949_953_421_999), kind: LogKind::EVENTS, position: 3, age: 20, ..Default::default() }, crate::Events::default()).write(&mut out);
    Frame::Value(ValueHeader { id: 1, object: packer.object(5), version: 2 }, crate::Value::default()).write(&mut out);
    let resolve = |body: &[u8]| {
        let mut context = Context::default();
        let mut items = Vec::new();
        for raw in wire::frames(body, &CLASSES) {
            let (kind, class, header, data) = raw.unwrap();
            match Frame::read(kind, class, header, data).unwrap() {
                Frame::Route(r) => context.route(&r),
                Frame::Base(b) => context.base(&b),
                _ => match Header::read(class, header).unwrap() {
                    Header::Unit(_) => {
                        let (h, rest) = split::<UnitHeader>(header.unwrap()).unwrap();
                        items.push((kind, format!("{:?}", context.unit(&h)), rest.to_vec(), data.to_vec()));
                    }
                    Header::Log(h) => items.push((kind, format!("{}", context.object(h.object)), vec![], data.to_vec())),
                    Header::Value(h) => items.push((kind, format!("{}", context.object(h.object)), vec![], data.to_vec())),
                    other => panic!("{other:?}"),
                },
            }
        }
        items
    };
    let relayed = repack(&out).unwrap();
    assert!(relayed.len() < out.len());
    assert_eq!(resolve(&relayed), resolve(&out));
    assert_eq!(resolve(&out).iter().filter(|i| i.2 == tail).count(), units().len());
}

/// Frame adapter selection is separate from packet bases; the shared writer preserves it and uses the same codec.
#[test]
fn shared_frame_context() {
    let mut shared = Context::default();
    shared.target = 9_007_199_254_740_993;
    shared.input = Some(777);
    shared.age = 41;
    shared.route = 4;
    let mut original = Packer { context: shared.clone() };
    let (mut actual, mut expected, mut headers, mut reference) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for unit in units() {
        let a = shared.write(&mut actual, &unit);
        let b = original.unit(&mut expected, &unit);
        Frame::Row(a.clone(), Line::default()).write(&mut actual);
        Frame::Row(b.clone(), Line::default()).write(&mut expected);
        headers.push(a);
        reference.push(b);
    }
    assert_eq!((headers, &actual, shared.target, shared.input, shared.age, shared.route),
        (reference, &expected, 9_007_199_254_740_993, Some(777), 41, 4));
    let (mut reader, mut back) = (Context::default(), Vec::new());
    for frame in crate::frames(&actual) {
        match frame.unwrap() {
            Frame::Base(base) => reader.base(&base),
            Frame::Row(header, _) => back.push(reader.unit(&header).unwrap()),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(back, units());
    let objects = [0, shared.target, 562_949_953_421_999, u64::MAX];
    assert_eq!(objects.map(|object| shared.object(shared.distance(object))), objects);
}
