use super::{
    binary::Protocol,
    observer::{Observer, Reason, Update},
};
use crate::{json, simd, testing::fixture};

fn recording(name: &str) -> (String, u16, u16, Vec<Vec<u8>>, Vec<Update>) {
    let records = fixture(name);
    let target = records
        .iter()
        .find_map(|(received, channel, line)| {
            if !received || channel != "control" {
                return None;
            }
            let value = json::parse(line).unwrap();
            Some(
                value
                    .root()
                    .get("result")?
                    .get("root_pane")?
                    .get("terminal_id")?
                    .str()?
                    .to_owned(),
            )
        })
        .unwrap();
    let mut expected: Vec<_> = records
        .iter()
        .filter(|(received, channel, _)| !received && channel == "native")
        .map(|(_, _, bytes)| Update::Write(bytes.clone()))
        .collect();
    let mut dimensions = None;
    for (_, channel, bytes) in &records {
        if channel != "render" {
            continue;
        }
        let value = json::parse(bytes).unwrap();
        let frame = value.root();
        let number = |key| frame.get(key).unwrap().u64().unwrap();
        let (cols, rows) = (number("width") as u16, number("height") as u16);
        dimensions = Some((cols, rows));
        let mut bytes = Vec::new();
        simd::plain::base64(frame.get("bytes").unwrap().bytes().unwrap(), &mut bytes).unwrap();
        expected.push(Update::Frame {
            seq: number("seq"),
            cols,
            rows,
            full: frame.get("full").unwrap().bool().unwrap(),
            bytes,
        });
    }
    let incoming = records
        .into_iter()
        .filter(|(received, channel, _)| *received && channel == "native")
        .map(|(_, _, bytes)| bytes)
        .collect();
    let (cols, rows) = dimensions.unwrap();
    (target, cols, rows, incoming, expected)
}

#[test]
fn observer_is_independent_of_receive_boundaries() {
    for (version, name) in [
        (19, "herdr-native19"),
        (19, "herdr-native19-wide"),
        (22, "herdr-native22"),
        (22, "herdr-native22-wide"),
        (22, "herdr-native22-modes"),
        (22, "herdr-native22-release"),
    ] {
        let (target, cols, rows, incoming, expected) = recording(name);
        let bytes = incoming.concat();
        for cut in 0..=bytes.len() {
            let mut out = Vec::new();
            let mut observer = Observer::new(
                Protocol::new(version).unwrap(),
                target.clone(),
                cols,
                rows,
                &mut out,
            );
            observer.receive(&bytes[..cut], &mut out);
            observer.receive(&bytes[cut..], &mut out);
            assert_eq!(out, expected, "{name}, cut {cut}");
        }
        for size in [1, 2, 3, 4, 7, 64, 1024] {
            let mut out = Vec::new();
            let mut observer = Observer::new(
                Protocol::new(version).unwrap(),
                target.clone(),
                cols,
                rows,
                &mut out,
            );
            for chunk in bytes.chunks(size) {
                observer.receive(chunk, &mut out);
            }
            assert_eq!(out, expected, "{name}, chunk {size}");
        }
    }
}

#[test]
fn observer_never_reinterprets_another_releases_handshake() {
    for (version, actual, source, configured) in [
        (22, 19, "herdr-native19", "herdr-native22-release"),
        (19, 22, "herdr-native22-release", "herdr-native19"),
    ] {
        let (target, cols, rows, incoming, _) = recording(source);
        let (_, _, _, _, expected) = recording(configured);
        let mut out = Vec::new();
        let mut observer = Observer::new(
            Protocol::new(version).unwrap(),
            target,
            cols,
            rows,
            &mut out,
        );
        observer.receive(&incoming[0], &mut out);
        let expected = vec![
            expected[0].clone(),
            Update::Fallback(Reason::Version(actual)),
        ];
        assert_eq!(out, expected);
        observer.receive(&incoming.concat(), &mut out);
        observer.end(&mut out);
        assert_eq!(out, expected);
    }
}

#[test]
fn observer_ignores_old_frames_and_falls_back_once_on_eof() {
    let (target, cols, rows, incoming, mut expected) = recording("herdr-native22-modes");
    let mut out = Vec::new();
    let mut observer = Observer::new(Protocol::new(22).unwrap(), target, cols, rows, &mut out);
    observer.receive(&incoming[0], &mut out);
    for frame in &incoming[1..] {
        observer.receive(frame, &mut out);
        observer.receive(frame, &mut out);
    }
    observer.receive(&incoming[1], &mut out);
    observer.end(&mut out);
    expected.push(Update::Fallback(Reason::Closed));
    assert_eq!(out, expected);
    observer.end(&mut out);
    observer.receive(&incoming.concat(), &mut out);
    assert_eq!(out, expected);
}

#[test]
fn observer_validates_the_handshake_before_observing() {
    let (target, cols, rows, incoming, expected) = recording("herdr-native22");
    for (offset, value, reason) in [
        (5, 23, Reason::Version(23)),
        (6, 0, Reason::Encoding),
        (7, 2, Reason::Malformed),
        (4, 1, Reason::Malformed),
    ] {
        let mut bytes = incoming[0].clone();
        bytes[offset] = value;
        let mut out = Vec::new();
        let mut observer = Observer::new(
            Protocol::new(22).unwrap(),
            target.clone(),
            cols,
            rows,
            &mut out,
        );
        observer.receive(&bytes, &mut out);
        assert_eq!(out, vec![expected[0].clone(), Update::Fallback(reason)]);
        let before = out.clone();
        observer.receive(&incoming.concat(), &mut out);
        observer.end(&mut out);
        assert_eq!(out, before);
    }
}

#[test]
fn observer_never_applies_a_diff_to_an_unknown_screen() {
    let (target, cols, rows, incoming, expected) = recording("herdr-native22");
    // This real recording's seq/width/height/full fields are single-byte values.
    for (record, offset, value) in [
        (1, 8, 0),
        (1, 6, 0),
        (1, 6, 18),
        (1, 7, 0),
        (1, 7, 10),
        (2, 5, 3),
    ] {
        let mut out = Vec::new();
        let mut observer = Observer::new(
            Protocol::new(22).unwrap(),
            target.clone(),
            cols,
            rows,
            &mut out,
        );
        for bytes in &incoming[..record] {
            observer.receive(bytes, &mut out);
        }
        let mut bytes = incoming[record].clone();
        bytes[offset] = value;
        observer.receive(&bytes, &mut out);
        let mut wanted = expected[..record + 1].to_vec();
        wanted.push(Update::Fallback(Reason::Malformed));
        assert_eq!(out, wanted);
    }
    let mut out = Vec::new();
    let mut observer = Observer::new(Protocol::new(22).unwrap(), target, cols, rows, &mut out);
    observer.receive(&incoming[1], &mut out);
    assert_eq!(
        out,
        vec![expected[0].clone(), Update::Fallback(Reason::Malformed)]
    );
}

#[test]
fn observer_rejects_bad_lengths_and_unfinished_frames() {
    let (target, cols, rows, incoming, expected) = recording("herdr-native22");
    for size in [0, u32::MAX] {
        let mut out = Vec::new();
        let mut observer = Observer::new(
            Protocol::new(22).unwrap(),
            target.clone(),
            cols,
            rows,
            &mut out,
        );
        let mut bytes = incoming[1].clone();
        bytes[..4].copy_from_slice(&size.to_le_bytes());
        observer.receive(&bytes, &mut out);
        assert_eq!(
            out,
            vec![expected[0].clone(), Update::Fallback(Reason::Malformed)]
        );
    }
    for bytes in &incoming {
        for cut in 1..bytes.len() {
            let mut out = Vec::new();
            let mut observer = Observer::new(
                Protocol::new(22).unwrap(),
                target.clone(),
                cols,
                rows,
                &mut out,
            );
            if bytes != &incoming[0] {
                observer.receive(&incoming[0], &mut out);
            }
            let mut wanted = out.clone();
            observer.receive(&bytes[..cut], &mut out);
            observer.end(&mut out);
            wanted.push(Update::Fallback(Reason::Malformed));
            assert_eq!(out, wanted);
        }
    }
}

#[test]
fn observer_preserves_the_servers_actual_rejection() {
    let (target, cols, rows, _, expected) = recording("herdr-native22-modes");
    let rejected = fixture("herdr-native22-modes")
        .into_iter()
        .find(|(received, channel, _)| *received && channel == "rejected")
        .unwrap()
        .2;
    for cut in 0..=rejected.len() {
        let mut out = Vec::new();
        let mut observer = Observer::new(
            Protocol::new(22).unwrap(),
            target.clone(),
            cols,
            rows,
            &mut out,
        );
        observer.receive(&rejected[..cut], &mut out);
        observer.receive(&rejected[cut..], &mut out);
        let wanted = vec![expected[0].clone(), Update::Fallback(Reason::Rejected("client version 23 is newer than server version 22; please upgrade the herdr server".into()))];
        assert_eq!(out, wanted);
        observer.end(&mut out);
        assert_eq!(out, wanted);
    }
}
