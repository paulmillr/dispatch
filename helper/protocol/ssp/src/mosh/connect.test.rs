use super::*;
use crate::fixture::{captures, hex, read};

/// The spec's example key and every key recorded in the interop captures: parsed to their bytes (the spec lists the
/// example's), and written back as the same text.
#[test]
fn keys() {
    let spec = read("spec.md");
    let line = spec.lines().find(|l| l.starts_with("- Key (connect line):")).unwrap();
    let (text, bytes) = (line.split('`').nth(1).unwrap(), hex(line.split('`').nth(3).unwrap()));
    assert_eq!(Key::parse(text).map(|k| k.0.to_vec()), Some(bytes));
    let texts: Vec<String> = captures().iter().map(|c| c.key.clone()).chain([text.to_string()]).collect();
    let round: Vec<Option<String>> = texts.iter().map(|t| Key::parse(t).map(|k| k.to_string())).collect();
    assert_eq!(round, texts.iter().map(|t| Some(t.clone())).collect::<Vec<_>>());
}

/// Keys that are not exactly 22 alphabet characters with zero padding bits are refused; every one of the 2^128 keys
/// round-trips (sampled: all byte values in every position).
#[test]
fn key_forms() {
    let good = "nm06PZNqgMup9qjsotif/A";
    let bad = ["", "nm06PZNqgMup9qjsotif/", "nm06PZNqgMup9qjsotif/AA", "nm06PZNqgMup9qjsotif/B", "nm06PZNqgMup9qjsotif/=",
        "nm06PZNqgMup9qjsotif-A", "nm06PZNqgMup9qjsotif/A ", "nm06PZNqgMup9qjsotif/A=="];
    assert_eq!(bad.map(Key::parse), [None; 8]);
    assert!(Key::parse(good).is_some());
    for pos in 0..16 {
        for value in 0..=255u8 {
            let mut k = [0x5a; 16];
            k[pos] = value;
            let text = Key(k).to_string();
            assert_eq!((text.len(), Key::parse(&text)), (22, Some(Key(k))));
        }
    }
}

/// The spec's connect line, the forms the stock wrapper accepts (trailing white space, CR) and refuses, and lines that
/// are not connect lines at all.
#[test]
fn connect_lines() {
    let key = Key::parse("nm06PZNqgMup9qjsotif/A").unwrap();
    let ok = Some(Ok(Connect { port: 60001, key }));
    let cases = [
        ("MOSH CONNECT 60001 nm06PZNqgMup9qjsotif/A", ok),
        ("MOSH CONNECT 60001 nm06PZNqgMup9qjsotif/A\r", ok),
        ("MOSH CONNECT 60001 nm06PZNqgMup9qjsotif/A \t ", ok),
        ("MOSH CONNECT 60001  nm06PZNqgMup9qjsotif/A", Some(Err(Malformed))),
        ("MOSH CONNECT  60001 nm06PZNqgMup9qjsotif/A", Some(Err(Malformed))),
        ("MOSH CONNECT 60001 nm06PZNqgMup9qjsotif/A x", Some(Err(Malformed))),
        ("MOSH CONNECT +6001 nm06PZNqgMup9qjsotif/A", Some(Err(Malformed))),
        ("MOSH CONNECT 0 nm06PZNqgMup9qjsotif/A", Some(Err(Malformed))),
        ("MOSH CONNECT 65536 nm06PZNqgMup9qjsotif/A", Some(Err(Malformed))),
        ("MOSH CONNECT 60001", Some(Err(Malformed))),
        ("MOSH CONNECT ", Some(Err(Malformed))),
        ("MOSH IP 192.0.2.2", None),
        ("[mosh-server detached, pid = 1234]", None),
        ("", None),
    ];
    for (line, expected) in cases {
        assert_eq!(Connect::parse(line), expected, "{line:?}");
    }
    let spec = read("spec.md");
    let printed = spec.split('`').find(|s| s.starts_with("MOSH CONNECT 6")).unwrap();
    assert_eq!(Connect { port: 60001, key }.to_string(), format!("{printed}\n"));
}
