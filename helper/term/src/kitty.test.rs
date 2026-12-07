use super::*;

/// Upstream apc.zig/graphics_command.zig bound payload text at65MiB. Repeat
/// the real unpadded RGB payload from limits.stream without a giant fixture.
#[test]
fn payload_limits_match_upstream() {
    let record = crate::fixture::read("limits.stream").into_iter().find(|r| r.kind == "out").unwrap();
    let split = record.bytes.iter().position(|b| *b == b';').unwrap() + 1;
    let prefix = &record.bytes[2..split];
    let text = &record.bytes[split..record.bytes.len() - 2];
    let mut seed = Reader::default();
    assert!(seed.feed(&record.bytes[2..record.bytes.len() - 2]));
    let seed = seed.complete().unwrap();
    for size in [(8 << 20) + 4, 65 << 20, (65 << 20) + 1] {
        let mut reader = Reader::default();
        assert!(reader.feed(prefix));
        let accepted = (0..size).step_by(text.len()).all(|at| reader.feed(&text[..text.len().min(size - at)]));
        assert_eq!(accepted, size <= 65 << 20, "payload text bytes {size}");
        let got = reader.complete().map(|c| (c.action, c.controls.values, c.controls.present, c.quiet, c.data));
        let want = (size <= 65 << 20).then(|| (seed.action, seed.controls.values, seed.controls.present, seed.quiet, seed.data.iter().copied().cycle().take(size / 4 * 3).collect::<Vec<_>>()));
        assert_eq!((accepted, got), (size <= 65 << 20, want));
    }
}
