use super::*;
use crate::testing::{Random, fixture};

/// Each fixture's received control lines as the stream they came in, fed in random pieces: the same lines come out.
#[test]
fn random_cuts_give_the_recorded_lines() {
    let mut random = Random::new(4);
    for name in ["tmux-control", "tmux-tui", "herdr-moves", "herdr-frames"] {
        let lines: Vec<Vec<u8>> = fixture(name)
            .into_iter()
            .filter(|r| r.0)
            .map(|r| r.2)
            .collect();
        let stream: Vec<u8> = lines
            .iter()
            .flat_map(|line| line.iter().chain(b"\n"))
            .copied()
            .collect();
        for _ in 0..8 {
            let mut cut = Lines::new(usize::MAX);
            let mut found = Vec::new();
            let mut at = 0;
            for _ in 0..stream.len() {
                if at == stream.len() {
                    break;
                }
                let end = (at + 1 + random.below(3000)).min(stream.len());
                cut.feed(&stream[at..end], |line| found.push(line.unwrap().to_vec()));
                at = end;
            }
            assert_eq!(found, lines);
        }
    }
}

/// Lines over the limit are dropped whole and reported once each, in their place, wherever the pieces end.
#[test]
fn long_lines_are_dropped_and_reported() {
    let mut random = Random::new(5);
    let lines: Vec<Vec<u8>> = fixture("tmux-find")
        .into_iter()
        .filter(|r| r.0)
        .map(|r| r.2)
        .collect();
    let limit = 300;
    let stream: Vec<u8> = lines
        .iter()
        .flat_map(|line| line.iter().chain(b"\n"))
        .copied()
        .collect();
    let expected: Vec<Result<Vec<u8>, Error>> = lines
        .iter()
        .map(|line| {
            if line.len() <= limit {
                Ok(line.clone())
            } else {
                Err(Error::Malformed)
            }
        })
        .collect();
    assert!(expected.iter().filter(|line| line.is_err()).count() > 100);
    assert!(expected.iter().filter(|line| line.is_ok()).count() > 100);
    let mut cut = Lines::new(limit);
    let mut found = Vec::new();
    let mut at = 0;
    for _ in 0..stream.len() {
        if at == stream.len() {
            break;
        }
        let end = (at + 1 + random.below(3000)).min(stream.len());
        cut.feed(&stream[at..end], |line| {
            found.push(line.map(<[u8]>::to_vec))
        });
        at = end;
    }
    assert_eq!(found, expected);
}
