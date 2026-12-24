use super::*;
use crate::fixture::{self, Random};
use crate::term::{Config, Term};

/// The recorded programs in ordinary use (fixtures/apps/apps.md), the kitty graphics cases and the upstream parity cases
/// (one terminal for all of each).
pub(crate) const APPS: [&str; 11] = ["apps/codex", "apps/claude", "apps/pi", "apps/batcat", "apps/nano", "apps/vim", "apps/micro", "apps/mc", "apps/pi-image", "kitty", "parity"];

/// A stream's units (kitty graphics on): after every piece the change set since the previous piece (since 0 every 16th
/// piece), and all scrollback rows and events at the end.
pub(crate) fn units(name: &str) -> Vec<Unit> {
    let (mut term, mut out, mut since, mut pieces): (Option<Term>, Vec<Unit>, u64, u64) = (None, Vec::new(), 0, 0);
    for record in fixture::read(&format!("{name}.stream")) {
        match (record.kind.as_str(), &mut term) {
            ("size", None) => term = Some(Term::new(Config { cols: record.number(0) as u16, rows: record.number(1) as u16, images: Config::IMAGES, ..Config::default() })),
            ("size", Some(term)) => drop(term.resize(record.number(0) as u16, record.number(1) as u16)),
            ("out", Some(term)) => {
                term.feed(&record.bytes);
                out.extend(term.changes(if pieces % 16 == 0 { 0 } else { since }));
                (since, pieces) = (term.version(), pieces + 1);
            }
            _ => {}
        }
    }
    let term = term.unwrap();
    out.extend(term.scrollback(0).chain(term.events(0)));
    out
}

fn encoded(unit: &Unit) -> Vec<u8> {
    let mut out = Vec::new();
    unit.encode(&mut out);
    out
}

/// Every unit of every stream, encoded and decoded: the same unit, from all of its bytes.
#[test]
fn units_round_trip() {
    let mut wrong = Vec::new();
    for name in fixture::STREAMS.iter().chain(&APPS) {
        for unit in units(name) {
            let bytes = encoded(&unit);
            if Unit::decode(&bytes) != Some((unit.clone(), bytes.len())) {
                wrong.push(format!("{name}: {unit:?}"));
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

/// Any bytes decode to a unit or to nothing, never a panic: random bytes, and real encodings cut short or with a byte
/// changed; a unit decoded from changed bytes encodes again to bytes that decode to it.
#[test]
fn decoding_takes_any_bytes() {
    let mut random = Random(17);
    for _ in 0..20_000 {
        let bytes: Vec<u8> = (0..random.below(64)).map(|_| random.next() as u8).collect();
        Unit::decode(&bytes);
    }
    let mut wrong = Vec::new();
    for name in fixture::STREAMS.iter().chain(&APPS) {
        for unit in units(name).iter().step_by(97) {
            let bytes = encoded(unit);
            for cut in 0..bytes.len() {
                if Unit::decode(&bytes[..cut]).is_some() {
                    wrong.push(format!("{name}: {cut} of {} bytes decoded", bytes.len()));
                }
                let mut changed = bytes.clone();
                changed[cut] = random.next() as u8;
                if let Some((unit, _)) = Unit::decode(&changed) {
                    let again = encoded(&unit);
                    if Unit::decode(&again).map(|(each, _)| each) != Some(unit) {
                        wrong.push(format!("{name}: byte {cut} changed decodes to a unit that does not round trip"));
                    }
                }
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}
