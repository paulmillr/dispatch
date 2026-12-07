use super::*;

#[test]
fn bed_profiles_preserve_both_directions() {
    let cases = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../bed/cases.json"));
    let cases = [
        ("clean", [Flow::default(); 2]),
        ("3g-like", [Flow { delay: 75_000_000, rate: 1_600_000, loss: 0 }; 2]),
        ("packet-loss", [Flow { delay: 20_000_000, rate: 0, loss: 100_000 }; 2]),
        ("high-latency", [Flow { delay: 250_000_000, rate: 0, loss: 0 }; 2]),
        ("devtools-fast-3g", [Flow { delay: 281_000_000, rate: 750_000, loss: 0 }, Flow { delay: 281_000_000, rate: 1_600_000, loss: 0 }]),
    ].map(|(name, expected)| (name, read(cases, name).unwrap(), expected));
    for (_, actual, expected) in cases { assert_eq!(actual, expected); }
}

#[test]
fn unsupported_bed_shaping_is_never_silently_discarded() {
    let cases = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../bed/cases.json"));
    let actual = ["jitter", "damage", "mixed", "blackout-45s", "bufferbloat", "unknown"]
        .map(|name| read(cases, name).map_err(|error| error.kind()));
    assert_eq!(actual, [Err(std::io::ErrorKind::Unsupported); 6]);
}
