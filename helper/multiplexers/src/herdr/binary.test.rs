use super::binary::{Message, Protocol};
use crate::{Error, json, simd, testing::fixture};

#[test]
fn observer_codec_matches_actual_client_and_server() {
    for (version, name, cols) in [
        (19, "herdr-native19", 17),
        (19, "herdr-native19-wide", 300),
        (22, "herdr-native22", 17),
        (22, "herdr-native22-wide", 300),
        (22, "herdr-native22-release", 17),
    ] {
        let protocol = Protocol::new(version).unwrap();
        let records = fixture(name);
        let target = records
            .iter()
            .find_map(|(received, channel, line)| {
                if !received || channel != "control" {
                    return None;
                }
                let json = json::parse(line).unwrap();
                let result = json.root().get("result")?;
                Some(
                    result
                        .get("root_pane")?
                        .get("terminal_id")?
                        .str()?
                        .to_owned(),
                )
            })
            .unwrap();
        let actual: Vec<_> = records
            .iter()
            .filter(|(received, channel, _)| !received && channel == "native")
            .map(|(_, _, line)| line.clone())
            .collect();
        let mut hello = Vec::new();
        protocol.hello(cols, 9, &mut hello);
        let mut observe = Vec::new();
        protocol.observe(&target, &mut observe);
        assert_eq!(vec![hello, observe], actual);

        let mut decoded = Vec::new();
        for (received, channel, line) in &records {
            if !received || channel != "native" {
                continue;
            }
            for end in 0..line.len() {
                assert_eq!(protocol.read(&line[..end]), Ok(None));
            }
            let (message, used) = protocol.read(line).unwrap().unwrap();
            assert_eq!(used, line.len());
            match message {
                Message::Welcome {
                    version: actual,
                    ansi,
                    error,
                } => {
                    assert_eq!((actual, ansi, error), (version, true, None));
                }
                Message::Frame {
                    seq,
                    cols,
                    rows,
                    full,
                    bytes,
                } => decoded.push((seq, cols, rows, full, bytes.to_vec())),
                other => panic!("{other:?}"),
            }
        }
        let expected: Vec<_> = records
            .iter()
            .filter(|(_, channel, _)| channel == "render")
            .map(|(_, _, line)| {
                let json = json::parse(line).unwrap();
                let frame = json.root();
                let number = |key| frame.get(key).unwrap().u64().unwrap();
                let mut bytes = Vec::new();
                simd::plain::base64(frame.get("bytes").unwrap().bytes().unwrap(), &mut bytes)
                    .unwrap();
                (
                    number("seq"),
                    number("width") as u16,
                    number("height") as u16,
                    frame.get("full").unwrap().bool().unwrap(),
                    bytes,
                )
            })
            .collect();
        assert_eq!(decoded, expected);
        assert_eq!(decoded.len(), 2);
    }
}

#[test]
fn native_framing_preserves_boundaries_and_rejects_corruption() {
    let protocol = Protocol::new(22).unwrap();
    let records: Vec<_> = fixture("herdr-native22")
        .into_iter()
        .filter(|(received, channel, _)| *received && channel == "native")
        .map(|(_, _, line)| line)
        .collect();
    let stream: Vec<_> = records.concat();
    let mut remaining = stream.as_slice();
    for line in &records {
        let actual = protocol.read(remaining).unwrap().unwrap();
        assert_eq!(Some(actual), protocol.read(line).unwrap());
        remaining = &remaining[actual.1..];
        let mut extra = line.clone();
        extra[0..4].copy_from_slice(&((line.len() - 3) as u32).to_le_bytes());
        extra.push(0);
        assert_eq!(protocol.read(&extra), Err(Error::Malformed));
        let mut oversized = line.clone();
        oversized[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(protocol.read(&oversized), Err(Error::Malformed));
        let mut empty = line.clone();
        empty[0..4].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(protocol.read(&empty), Err(Error::Malformed));
    }
    assert!(remaining.is_empty());
}

#[test]
fn only_verified_released_protocols_are_admitted() {
    assert_eq!(
        [0, 18, 19, 20, 21, 22, 23, u32::MAX].map(Protocol::new),
        [
            None,
            None,
            Some(Protocol(19)),
            None,
            None,
            Some(Protocol(22)),
            None,
            None
        ]
    );
}

#[test]
fn native_fields_follow_their_declared_wire_types() {
    let protocol = Protocol::new(22).unwrap();
    let records: Vec<_> = fixture("herdr-native22")
        .into_iter()
        .filter(|(received, channel, _)| *received && channel == "native")
        .map(|(_, _, line)| line)
        .collect();
    // Known messages in this capture have single-byte counters and dimensions.
    // Replace each with a wider representation which the declared type cannot carry.
    for (record, offset, marker, size) in [
        (0, 4, 253, 8),
        (0, 5, 253, 8),
        (0, 6, 253, 8),
        (1, 6, 252, 4),
        (1, 7, 252, 4),
    ] {
        let mut line = records[record].clone();
        let mut replacement = vec![marker];
        replacement.extend_from_slice(&(u64::from(line[offset])).to_le_bytes()[..size]);
        line.splice(offset..offset + 1, replacement);
        let size = (line.len() - 4) as u32;
        line[..4].copy_from_slice(&size.to_le_bytes());
        assert_eq!(protocol.read(&line), Err(Error::Malformed));
    }
    for (record, offset) in [(0, 7), (1, 8), (2, 8)] {
        let mut line = records[record].clone();
        line[offset] = 2;
        assert_eq!(protocol.read(&line), Err(Error::Malformed));
    }
}
