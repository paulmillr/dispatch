use super::*;
use crate::testing::{Random, fixture};

const TMUX: [&str; 5] = [
    "tmux-control",
    "tmux-layouts",
    "tmux-session",
    "tmux-find",
    "tmux-tui",
];

/// Every `%output` payload the fixtures hold.
fn payloads() -> Vec<Vec<u8>> {
    TMUX.iter()
        .flat_map(|name| fixture(name))
        .filter(|(received, _, line)| *received && line.starts_with(b"%output %"))
        .map(|(_, _, line)| {
            // A pty can double the `\r` it puts before `\n` (the recordings hold some `\r\r\n`): every one goes.
            let line = &line[..line
                .iter()
                .rposition(|b| *b != b'\r')
                .map_or(0, |at| at + 1)];
            let start = 8 + line[8..].iter().position(|b| *b == b' ').unwrap() + 1;
            line[start..].to_vec()
        })
        .collect()
}

/// Every terminal frame's base64 text.
fn frames() -> Vec<Vec<u8>> {
    ["herdr-frames", "herdr-moves"]
        .iter()
        .flat_map(|name| fixture(name))
        .filter_map(|(_, channel, line)| {
            let rest = line
                .strip_prefix(br#"{"bytes":""#)
                .filter(|_| channel.starts_with("pane:"))?;
            Some(rest[..rest.iter().position(|b| *b == b'"').unwrap()].to_vec())
        })
        .collect()
}

fn all(find: fn(&[u8], u8, u8) -> Option<usize>, hay: &[u8], a: u8, b: u8) -> Vec<usize> {
    let mut found = Vec::new();
    let mut at = 0;
    for _ in 0..=hay.len() {
        let Some(index) = find(&hay[at..], a, b) else {
            break;
        };
        found.push(at + index);
        at += index + 1;
    }
    found
}

#[test]
fn find_matches_plain_on_every_line_and_alignment() {
    let lines: Vec<Vec<u8>> = TMUX
        .iter()
        .chain(&["herdr-moves", "herdr-frames"])
        .flat_map(|n| fixture(n))
        .map(|r| r.2)
        .collect();
    for line in &lines {
        for (a, b) in [
            (b'\n', b'\n'),
            (b'\\', b'\\'),
            (b'"', b'\\'),
            (0x1b, 0x07),
            (b'\r', b'%'),
        ] {
            for offset in 0..17.min(line.len() + 1) {
                let hay = &line[offset..];
                assert_eq!(all(find, hay, a, b), all(plain::find, hay, a, b));
            }
        }
    }
    let mut random = Random::new(1);
    for _ in 0..20_000 {
        let hay: Vec<u8> = (0..random.below(200))
            .map(|_| b"ab\\\n\"x"[random.below(6)])
            .collect();
        assert_eq!(
            all(find, &hay, b'\\', b'"'),
            all(plain::find, &hay, b'\\', b'"')
        );
        assert_eq!(
            all(find, &hay, b'\n', b'\n'),
            all(plain::find, &hay, b'\n', b'\n')
        );
    }
}

/// `positions` finds what a byte-by-byte look finds: real lines at every alignment and random ones.
#[test]
fn positions_match_plain() {
    let mut random = Random::new(5);
    let mut lines: Vec<Vec<u8>> = TMUX.iter().flat_map(|n| fixture(n)).map(|r| r.2).collect();
    for _ in 0..2000 {
        lines.push(
            (0..random.below(100))
                .map(|_| b"{}|:ab"[random.below(6)])
                .collect(),
        );
    }
    for line in &lines {
        for set in [*b"{}|:", *b"\"' \t", *b"||||"] {
            for offset in 0..17.min(line.len() + 1) {
                let hay = &line[offset..];
                let expected: Vec<usize> = (0..hay.len())
                    .filter(|at| set.contains(&hay[*at]))
                    .collect();
                assert_eq!(positions(hay, set).collect::<Vec<_>>(), expected);
            }
        }
    }
}

/// `splitn` cuts as `slice::splitn` does: real lines and random ones, every count up to past the pieces there are.
#[test]
fn splitn_matches_slices() {
    let mut random = Random::new(4);
    let mut lines: Vec<Vec<u8>> = TMUX.iter().flat_map(|n| fixture(n)).map(|r| r.2).collect();
    for _ in 0..2000 {
        lines.push(
            (0..random.below(100))
                .map(|_| b"a| b"[random.below(4)])
                .collect(),
        );
    }
    for line in &lines {
        for byte in *b"| " {
            let pieces = line.iter().filter(|b| **b == byte).count() + 1;
            for n in (0..=pieces + 1).chain([usize::MAX]) {
                let expected: Vec<&[u8]> = line.splitn(n, |b| *b == byte).collect();
                assert_eq!(splitn(line, n, byte).collect::<Vec<_>>(), expected);
            }
        }
    }
}

#[test]
/// Plain against a second reading of every real payload: digits through `from_str_radix`.
fn plain_unescape_reads_real_payloads() {
    for line in payloads() {
        let line = &line;
        let mut out = b"kept".to_vec();
        plain::unescape(line, &mut out).unwrap();
        let mut expected = b"kept".to_vec();
        let mut at = 0;
        for _ in 0..line.len() {
            if at >= line.len() {
                break;
            }
            if line[at] == b'\\' {
                expected.push(
                    u8::from_str_radix(std::str::from_utf8(&line[at + 1..at + 4]).unwrap(), 8)
                        .unwrap(),
                );
                at += 4;
            } else {
                expected.push(line[at]);
                at += 1;
            }
        }
        assert_eq!(out, expected);
    }
}

/// Both paths agree on every real payload, every cut of it (cuts end inside escapes) and a broken digit.
#[test]
fn unescape_matches_plain() {
    let mut random = Random::new(2);
    let run = |f: fn(&[u8], &mut Vec<u8>) -> Result<(), Error>, input: &[u8]| {
        let mut out = b"prefix".to_vec();
        let result = f(input, &mut out);
        (result, out)
    };
    for payload in payloads() {
        let plain = run(plain::unescape, &payload);
        assert_eq!(plain.0, Ok(()));
        assert_eq!(run(unescape, &payload), plain);
        for _ in 0..4 {
            let cut = &payload[..random.below(payload.len() + 1)];
            assert_eq!(run(unescape, cut), run(plain::unescape, cut));
        }
        if let Some(at) = payload.iter().position(|b| *b == b'\\') {
            let mut broken = payload.clone();
            broken[at + 1 + random.below(3)] = b'8';
            let result = run(plain::unescape, &broken);
            assert_eq!(result, (Err(Error::Malformed), b"prefix".to_vec()));
            assert_eq!(run(unescape, &broken), result);
        }
    }
}

/// Plain decoding is checked by encoding back to the recorded text; the vector path must give the same bytes, and
/// the same refusal for cuts and for a character outside the alphabet.
#[test]
fn base64_matches_plain_and_round_trips() {
    let mut random = Random::new(3);
    let run = |f: fn(&[u8], &mut Vec<u8>) -> Result<(), Error>, input: &[u8]| {
        let mut out = b"prefix".to_vec();
        let result = f(input, &mut out);
        (result, out)
    };
    let frames = frames();
    assert!(frames.len() > 100);
    for text in frames {
        let plain = run(plain::base64, &text);
        assert_eq!(plain.0, Ok(()));
        let mut encoded = Vec::new();
        encode(&plain.1[6..], &mut encoded);
        assert_eq!(encoded, text);
        assert_eq!(run(base64, &text), plain);
        for _ in 0..4 {
            let cut = &text[..random.below(text.len() + 1)];
            assert_eq!(run(base64, cut), run(plain::base64, cut));
        }
        let mut broken = text.clone();
        broken[random.below(text.len().saturating_sub(4))] = b'*';
        let result = run(plain::base64, &broken);
        assert_eq!(result, (Err(Error::Malformed), b"prefix".to_vec()));
        assert_eq!(run(base64, &broken), result);
    }
}
