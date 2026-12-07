use super::*;
use crate::fixture::{self, Random};
use crate::term::Config;
use std::hash::{DefaultHasher, Hash, Hasher};

/// A state without its image bytes: a replica may show a placement before its bytes arrive (a placeholder).
fn hash(snapshot: &Snapshot) -> u64 {
    let mut hasher = DefaultHasher::new();
    Snapshot { images: Default::default(), ..snapshot.clone() }.hash(&mut hasher);
    hasher.finish()
}

/// Rehash only when the compared content changes. A version match alone proves nothing about the replica.
fn digest(snapshot: &Snapshot, previous: &mut Option<(Snapshot, u64)>) -> u64 {
    if let Some((held, value)) = previous
        && snapshot.frame == held.frame && snapshot.buffers == held.buffers
        && snapshot.meta == held.meta && snapshot.placements == held.placements
    {
        return *value;
    }
    let value = hash(snapshot);
    *previous = Some((snapshot.clone(), value));
    value
}

/// The streams the tests play: the recorded ones, pi showing images, the kitty graphics cases and the upstream parity
/// cases (progress and status records among them; one terminal for all of each).
const STREAMS: [&str; 10] = ["codex", "claude", "seq", "yes", "shell", "source", "json", "apps/pi-image", "kitty", "parity"];

/// A stream's terminal (kitty graphics on) and its pieces (resizes in between), as recorded.
fn play(name: &str, mut each: impl FnMut(&mut Term)) -> Term {
    let mut term: Option<Term> = None;
    for record in fixture::read(&format!("{name}.stream")) {
        match (record.kind.as_str(), &mut term) {
            ("size", None) => term = Some(Term::new(Config { cols: record.number(0) as u16, rows: record.number(1) as u16, images: Config::IMAGES, ..Config::default() })),
            ("size", Some(term)) => drop(term.resize(record.number(0) as u16, record.number(1) as u16)),
            ("out", Some(term)) => {
                term.feed(&record.bytes);
                each(term);
            }
            _ => {}
        }
    }
    term.unwrap()
}

/// Every stream played into a terminal; after each piece some change sets go out (from the replica's version, from
/// older and from newer bases), their units shuffled, dropped, duplicated and held back for later, and the bytes of some
/// images placements name (the image stream: `Term::blob` to `Replica::put`). Whatever the replica shows is a state
/// the terminal had at that version (its image bytes aside: those it holds are the terminal's), its status one the
/// terminal had; scrollback rows it holds are the terminal's; once one change set from its version and every image's
/// bytes arrive, it shows the terminal's state and status now, bytes included.
#[test]
fn a_replica_shows_only_states_the_terminal_had() {
    let mut wrong = Vec::new();
    for (seed, name) in STREAMS.iter().enumerate() {
        let (mut random, mut replica, mut late) = (Random(seed as u64 * 7919 + 1), Replica::new(), Vec::new());
        let (mut states, mut scrollback, mut seen) = (std::collections::HashMap::new(), std::collections::HashMap::new(), 0);
        let mut statuses = vec![Status::default()];
        let mut previous = None;
        let mut check = |replica: &Replica, states: &std::collections::HashMap<u64, u64>, statuses: &Vec<Status>, wrong: &mut Vec<String>| {
            let shown = replica.snapshot();
            if shown.is_some() && shown.as_ref().map(|view| digest(view, &mut previous)) != states.get(&replica.version()).copied() {
                wrong.push(format!("{name}: version {} is not the terminal's", replica.version()));
            }
            if replica.status().is_some_and(|status| !statuses.contains(status)) {
                wrong.push(format!("{name}: a status the terminal never had"));
            }
            for (key, bytes) in shown.iter().flat_map(|snapshot| &snapshot.images) {
                if crate::hash(bytes) != *key {
                    wrong.push(format!("{name}: an image's bytes are not the ones its hash names"));
                }
            }
        };
        let term = play(name, |term| {
            states.insert(term.version(), hash(&term.snapshot()));
            if statuses.last() != Some(term.status()) {
                statuses.push(term.status().clone());
            }
            for unit in term.scrollback(seen) {
                if let Unit::Scrollback { position, line, .. } = unit {
                    scrollback.insert(position, line);
                }
            }
            seen = term.frame().scrollback.1;
            for _ in 0..random.below(3) {
                let base = match random.below(4) {
                    0 => replica.version().saturating_sub(random.below(5)),
                    1 => replica.version() + random.below(3),
                    _ => replica.version(),
                };
                let mut units = term.changes(base);
                units.extend(term.scrollback(random.below(term.frame().scrollback.1 + 1)).take(8));
                for _ in 0..units.len() {
                    let (a, b) = (random.below(units.len() as u64) as usize, random.below(units.len() as u64) as usize);
                    units.swap(a, b);
                }
                for unit in units {
                    if let (Unit::Placement(placement), 0) = (&unit, random.below(3)) {
                        replica.put(term.blob(&placement.image.hash).unwrap().to_vec());
                    }
                    match random.below(10) {
                        0..=2 => {}
                        3 => late.push(unit),
                        4 => {
                            replica.apply(unit.clone());
                            replica.apply(unit);
                        }
                        _ => drop(replica.apply(unit)),
                    }
                    check(&replica, &states, &statuses, &mut wrong);
                }
            }
            if random.below(8) == 0 {
                for unit in late.drain(..) {
                    replica.apply(unit);
                    check(&replica, &states, &statuses, &mut wrong);
                }
            }
        });
        for unit in term.changes(replica.version()) {
            replica.apply(unit);
        }
        for placement in term.snapshot().placements.iter().flatten() {
            replica.put(term.blob(&placement.image.hash).unwrap().to_vec());
        }
        if replica.snapshot() != Some(term.snapshot()) || replica.status() != Some(term.status()) {
            wrong.push(format!("{name}: the whole last change set did not bring the terminal's state"));
        }
        for (position, line) in replica.scrollback() {
            if scrollback.get(&position) != Some(line) {
                wrong.push(format!("{name}: scrollback row {position} is not the terminal's"));
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

/// `changes(v)` holds exactly what differs from the state at v: the rows and placements not in it (by identity and
/// version), each layout when its rows or placements differ, the meta and the status when they changed (a title set and
/// set back is a change). So a flood that scrolled thousands of lines through changes one screen of rows.
#[test]
fn changes_hold_exactly_what_differs() {
    let keys = |snapshot: &Snapshot| -> std::collections::BTreeSet<(u64, u64)> {
        snapshot.buffers.iter().flatten().map(|row| (row.id, row.version)).chain(snapshot.placements.iter().flatten().map(|placement| (placement.id, placement.version))).collect()
    };
    let (mut got, mut want) = (Vec::new(), Vec::new());
    for name in STREAMS {
        let (mut states, mut pieces) = (Vec::new(), 0);
        let term = play(name, |term| {
            pieces += 1;
            if pieces % 64 == 1 {
                states.push(term.snapshot());
            }
        });
        let now = term.snapshot();
        for old in &states {
            let units = term.changes(old.frame.version);
            let rows: std::collections::BTreeSet<(u64, u64)> = units.iter().filter_map(|unit| match unit {
                Unit::Row(row) => Some((row.id, row.version)),
                Unit::Placement(placement) => Some((placement.id, placement.version)),
                _ => None,
            }).collect();
            let layouts: Vec<usize> = units.iter().filter_map(|unit| match unit {
                Unit::Layout { buffer, .. } => Some(*buffer),
                _ => None,
            }).collect();
            let meta = units.iter().any(|unit| matches!(unit, Unit::Meta { .. }));
            let status = units.iter().any(|unit| matches!(unit, Unit::Status { .. }));
            got.push((name, old.frame.version, rows, layouts, meta, status));
            let differs = |buffer: usize| {
                old.buffers[buffer].iter().map(|row| (row.id, row.version)).ne(now.buffers[buffer].iter().map(|row| (row.id, row.version)))
                    || old.placements[buffer].iter().map(|each| (each.id, each.version)).ne(now.placements[buffer].iter().map(|each| (each.id, each.version)))
            };
            let (rows, layouts) = (keys(&now).difference(&keys(old)).copied().collect(), (0..2).filter(|buffer| differs(*buffer)).collect());
            want.push((name, old.frame.version, rows, layouts, old.frame.meta != now.frame.meta, old.frame.status != now.frame.status));
        }
    }
    assert_eq!(got, want);
}


/// Whether the pane reads a password is the host's to set (from the pty's settings), in the status: a new status
/// version only when it changes, kept when the program reports its status, carried to a replica over the wire.
#[test]
fn the_host_sets_password_input() {
    let mut term = crate::term::Term::new(Config { cols: 20, rows: 4, ..Config::default() });
    let mut replica = Replica::new();
    let mut seen = Vec::new();
    let mut step = |term: &mut crate::term::Term, replica: &mut Replica, since: u64| {
        let units: Vec<Unit> = term.changes(since).into_iter().filter(|unit| matches!(unit, Unit::Status { .. })).collect();
        for unit in &units {
            let mut bytes = Vec::new();
            unit.encode(&mut bytes);
            let (decoded, _) = Unit::decode(&bytes).unwrap();
            replica.apply(decoded);
        }
        seen.push((units.len(), replica.status().map(|s| (s.password_input, s.progress))));
        term.version()
    };
    let mut since = step(&mut term, &mut replica, 0);
    term.set_password_input(true);
    since = step(&mut term, &mut replica, since);
    term.set_password_input(true);
    since = step(&mut term, &mut replica, since);
    term.feed(b"\x1b]9;4;1;50\x07");
    since = step(&mut term, &mut replica, since);
    term.set_password_input(false);
    step(&mut term, &mut replica, since);
    let half = Some(Progress::Set(Some(50)));
    assert_eq!(seen, vec![(1, Some((false, None))), (1, Some((true, None))), (0, Some((true, None))), (1, Some((true, half))), (1, Some((false, half)))]);
}
