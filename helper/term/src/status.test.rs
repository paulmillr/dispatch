use crate::fixture::{self, Random};
use crate::sync::{Event, Unit};
use crate::term::{Config, Term};
use crate::wire::tests::APPS;

/// A terminal's accepted reports are numbered even when identical or coalesced; clears and resets keep the counter.
#[test]
fn reports_keep_their_serials() {
    let records = fixture::read("reports.stream");
    let output = |prefix: &[u8]| records.iter().find(|r| r.kind == "out" && r.bytes.starts_with(prefix)).unwrap().bytes.clone();
    let report = output(b"\x1b]7501;state=working:app=cargo");
    let query = output(b"\x1b]7501;?");
    let clear = output(b"\x1b]7501;state=clear\x1b\\");
    let reset = output(b"\x1b]7501;state=working\x1b\\\x1bc");
    let reset = &reset[reset.len() - b"\x1bc".len()..];
    let invalid = output(b"\x1b]7501;state=bogus");
    let end = invalid.windows(2).position(|bytes| bytes == b"\x1b\\").unwrap() + b"\x1b\\".len();
    let both = [report.as_slice(), report.as_slice()].concat();
    let parts = output(b"\x1b]7501;state=blocked:id=deploy:");
    let records = [
        crate::Record {
            id: String::new(), activity: crate::Activity::Working, need: None, progress: Some(40),
            app: "cargo".into(), title: "Build".into(), message: "Compiling a crate".into(), serial: 0,
        },
        crate::Record {
            id: "deploy".into(), activity: crate::Activity::Blocked, need: Some(crate::Need::Permission), progress: None,
            app: String::new(), title: String::new(), message: String::new(), serial: 0,
        },
        crate::Record {
            id: "deploy/us-east".into(), activity: crate::Activity::Done, need: None, progress: None,
            app: "deploy".into(), title: String::new(), message: String::new(), serial: 0,
        },
    ];
    let steps: &[(Option<&[u8]>, &[(usize, u64)])] = &[
        (Some(&report), &[(0, 1)]), (Some(&report), &[(0, 2)]), (Some(&both), &[(0, 4)]),
        (Some(&query), &[(0, 4)]), (Some(&invalid[..end]), &[(0, 4)]), (Some(&clear), &[]),
        (Some(&report), &[(0, 5)]), (Some(reset), &[]), (Some(&report), &[(0, 6)]),
        (None, &[]), (Some(&report), &[(0, 7)]),
        (Some(&parts), &[(0, 7), (1, 8), (2, 9)]), (Some(&report), &[(1, 8), (2, 9), (0, 10)]),
    ];
    for cut in [usize::MAX, 1] {
        let (mut term, mut drawn, mut scanner) = (Term::new(Config::default()), Term::new(Config::default()), crate::Scanner::new(&Config::default()));
        for &(bytes, serials) in steps {
            if let Some(bytes) = bytes {
                for chunk in bytes.chunks(cut) {
                    term.feed(chunk);
                    drawn.draw(chunk);
                    for note in scanner.scan(chunk) { drawn.note(note); }
                }
            } else {
                term.exit();
                for note in scanner.exit() { drawn.note(note); }
            }
            let expected = crate::Status {
                records: serials.iter().map(|&(index, serial)| crate::Record { serial, ..records[index].clone() }).collect(),
                ..Default::default()
            };
            assert_eq!((term.status(), drawn.status()), (&expected, &expected));
        }
    }
}

/// The bell is the pane's state: set when it rings, cleared by a visit, never sent again once visited. Each BEL the
/// program rings (an `Event::Bell`, as Ghostty rings: parity.expected, reports.expected) counts in the status until the
/// pane is visited, whatever else the program reports (progress, records, a reset); a visit sets the count to 0 in a
/// new status version (none when nothing rang), so a receiver that missed the bells and takes the changes since before
/// the visit holds 0. Every recorded stream into one terminal (bells, then what else changes the status), a visit
/// after a random half, eighth, none of the pieces.
#[test]
fn bells_count_until_a_visit() {
    let (mut random, mut wrong, mut rung) = (Random(0x9E3779B97F4A7C15), Vec::new(), 0);
    for every in [2, 8, u64::MAX] {
        // The terminal and the event position of its last visit.
        let (mut term, mut seen): (Option<Term>, u64) = (None, 0);
        for name in fixture::STREAMS.iter().chain(&APPS).chain(&["reports"]) {
            for (piece, record) in fixture::read(&format!("{name}.stream")).into_iter().enumerate() {
                let size = || (record.number(0) as u16, record.number(1) as u16);
                match (record.kind.as_str(), &mut term) {
                    ("size", None) => {
                        let made = Term::new(Config { cols: size().0, rows: size().1, events: usize::MAX, images: Config::IMAGES, ..Config::default() });
                        seen = made.frame().events.1;
                        term = Some(made);
                    }
                    ("size", Some(term)) => drop(term.resize(size().0, size().1)),
                    ("out", Some(term)) => {
                        term.feed(&record.bytes);
                        let bells = term.events(seen).filter(|unit| matches!(unit, Unit::Event { event: Event::Bell, .. })).count() as u64;
                        rung += bells;
                        // After the piece: the count; after a visit: the count and the statuses sent since before it.
                        let (mut got, mut want) = ((term.status().bell, None), (bells, None));
                        if random.below(every) == 0 {
                            let before = term.version();
                            term.visit();
                            seen = term.frame().events.1;
                            let sent = term.changes(before).into_iter().filter_map(|unit| if let Unit::Status { status, .. } = unit { Some(status.bell) } else { None });
                            got.1 = Some((term.status().bell, sent.collect::<Vec<u64>>()));
                            want.1 = Some((0, if bells > 0 { vec![0] } else { Vec::new() }));
                        }
                        if got != want && wrong.len() < 5 {
                            wrong.push(format!("{name} record {piece} (a visit in {every}): {got:?}, want {want:?}"));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    assert_eq!((wrong, rung > 0), (Vec::<String>::new(), true));
}
