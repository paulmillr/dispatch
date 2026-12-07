use crate::{Config, Term};
use crate::fixture;

/// Upstream's OSC parser maps 0 and 2 to the same title command; its stream handler ignores 1. Reuse parity's actual
/// title cases (lengths, UTF8, empty), comparing every published field and replies, including unchanged-state versions.
#[test]
fn osc_titles_have_upstreams_state() {
    let records = fixture::read("parity.stream");
    let seed = &records.iter().find(|record| record.kind == "out").unwrap().bytes;
    let (mut active, mut title) = (false, Vec::new());
    for record in &records {
        if record.kind == "case" {
            active = record.words == ["titles"];
        } else if active && record.kind == "out" {
            // The last source piece contains OSC1 followed by OSC2: isolate the first complete command.
            let end = record.bytes.windows(2).position(|bytes| bytes == b"\x1b\\").unwrap() + 2;
            let input = &record.bytes[..end];
            if title.is_empty() { title = input.to_vec(); }
            for mode in *b"012" {
                let [mut got, mut want] = std::array::from_fn(|_| Term::new(Config { cols: 20, rows: 4, ..Config::default() }));
                for term in [&mut got, &mut want] {
                    term.feed(seed);
                    term.feed(&title);
                }
                let mut input = input.to_vec();
                input[2] = mode;
                let replies = got.feed(&input);
                input[2] = b'2';
                let expected = if mode == b'1' { Vec::new() } else { want.feed(&input) };
                assert_eq!((replies, got.snapshot()), (expected, want.snapshot()));
            }
        }
    }
    assert!(!title.is_empty());
}
