use crate::cell::Wide;
use crate::fixture::{self, Random};
use crate::term::{Config, Term, mode};

/// The primary screen's scrollback and rows as lines: wrapped rows joined, a wide character's second cell and a spacer
/// adding nothing, an empty cell a space, trailing spaces dropped; trailing empty lines dropped.
fn lines(term: &Term) -> Vec<String> {
    let rows = term.scrollback.since(0).map(|(.., line)| line).chain(term.buffers[0].rows.iter().map(|row| row.line.clone()));
    let (mut out, mut open) = (Vec::<String>::new(), false);
    for line in rows {
        if !open {
            out.push(String::new());
        }
        let text: String = line.cells.iter().filter(|cell| matches!(cell.wide, Wide::Narrow | Wide::Wide))
            .map(|cell| if cell.text == 0 { " ".to_string() } else { line.text(*cell) }).collect();
        out.last_mut().unwrap().push_str(&text);
        open = line.wrapped;
    }
    for text in &mut out {
        text.truncate(text.trim_end_matches(' ').len());
    }
    while out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    out
}

/// Every recorded stream with about 24 resizes to random sizes in between (rows from 1, columns from 2: a wide character
/// needs two): with autowrap on, a resize only moves text (rewraps it, trades rows between screen and scrollback, drops or
/// adds blank rows at the bottom), so the lines are the same before and after. (Shells here do not redraw their
/// prompts: one that does gets its prompt cleared, which upstream_ghosttys_cases_show_the_same checks.)
#[test]
fn resizes_keep_every_line() {
    let mut wrong = Vec::new();
    for (index, name) in fixture::STREAMS.iter().enumerate() {
        let mut random = Random(index as u64 * 7919 + 1);
        let (mut term, records): (Option<Term>, Vec<_>) = (None, fixture::read(&format!("{name}.stream")));
        let every = records.iter().filter(|record| record.kind == "out").count() as u64 / 24 + 1;
        for (piece, record) in records.into_iter().enumerate() {
            match (record.kind.as_str(), &mut term) {
                ("size", None) => term = Some(Term::new(Config { cols: record.number(0) as u16, rows: record.number(1) as u16, scrollback: usize::MAX, redraw: false, ..Config::default() })),
                ("size", Some(term)) => drop(term.resize(record.number(0) as u16, record.number(1) as u16)),
                ("out", Some(term)) => {
                    term.feed(&record.bytes);
                    if random.below(every) == 0 {
                        let (cols, rows) = (2 + random.below(160) as u16, 1 + random.below(50) as u16);
                        let (before, wrap) = (lines(term), term.get(mode::WRAP));
                        term.resize(cols, rows);
                        if wrap && lines(term) != before {
                            wrong.push((name, piece, cols, rows));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    assert_eq!(wrong, Vec::new());
}
