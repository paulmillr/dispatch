//! Feeds recorded streams (*.stream, fixtures/corpus.py's format) to this crate's terminal and to an independent reference
//! screen side by side and compares, after every piece, the lines both draw: a line's text one byte per cell (ASCII as
//! itself, any other character `?` per cell), the screen row it starts on. Prints each stream's count of pieces that
//! differ and its first differences.
//! Usage: cargo run --release --manifest-path oracle/Cargo.toml -- STREAM_OR_DIRECTORY...

mod reference;
use reference::Screen;
use dispatch_protocol_term::{Config, Term, Wide};

type Lines = Vec<(Option<usize>, String)>;

/// Records: a header line, and for `out`/`in`/`text` N bytes and a newline.
fn records(data: &[u8]) -> Vec<(String, Vec<String>, Vec<u8>)> {
    let (mut out, mut at) = (Vec::new(), 0);
    while at < data.len() {
        let end = at + data[at..].iter().position(|byte| *byte == b'\n').unwrap();
        let mut words: Vec<String> = String::from_utf8_lossy(&data[at..end]).split(' ').map(str::to_string).collect();
        let kind = words.remove(0);
        at = end + 1;
        let mut bytes = Vec::new();
        if matches!(kind.as_str(), "out" | "in" | "text") {
            let count: usize = words[0].parse().unwrap();
            bytes = data[at..at + count].to_vec();
            at += count + 1;
        }
        out.push((kind, words, bytes));
    }
    out
}

/// The reference model's lines: joined wrapped rows holding a written cell.
fn model(screen: &Screen<usize>) -> Lines {
    screen.lines().into_iter().map(|line| (line.row, String::from_utf8_lossy(&line.text).into_owned())).collect()
}

/// This crate's lines, drawn the same way.
fn mine(term: &Term) -> Lines {
    let snapshot = term.snapshot();
    let rows = &snapshot.buffers[usize::from(snapshot.frame.display.alt)];
    let mut out = Vec::new();
    for start in 0..rows.len() {
        if start > 0 && rows[start - 1].line.wrapped {
            continue;
        }
        let (mut text, mut written) = (Vec::new(), Vec::new());
        for row in &rows[start..] {
            let line = &row.line;
            for cell in &line.cells {
                let first = line.text(*cell).chars().next();
                text.push(match (cell.wide, first) {
                    (Wide::Tail, _) => b'?',
                    (_, None) => b' ',
                    (_, Some(char)) if char.is_ascii() => char as u8,
                    _ => b'?',
                });
                written.push(cell.wide == Wide::Tail || cell.text != 0);
            }
            if !line.wrapped {
                break;
            }
        }
        while written.last() == Some(&false) && text.last() == Some(&b' ') {
            written.pop();
            text.pop();
        }
        if written.iter().any(|each| *each) {
            out.push((Some(start), String::from_utf8(text).unwrap()));
        }
    }
    out
}

fn main() {
    let mut paths = Vec::new();
    for arg in std::env::args().skip(1) {
        match std::fs::read_dir(&arg) {
            Ok(entries) => paths.extend(entries.map(|entry| entry.unwrap().path())),
            Err(_) => paths.push(arg.into()),
        }
    }
    paths.sort();
    let (mut total, mut differ) = (0, 0);
    for path in paths.iter().filter(|path| path.extension().is_some_and(|extension| extension == "stream")) {
        let data = std::fs::read(path).unwrap();
        let (mut screen, mut term): (Option<Screen<usize>>, Option<Term>) = (None, None);
        let (mut pieces, mut bad, mut shown, mut at) = (0, 0, Vec::new(), 0usize);
        for (kind, words, bytes) in records(&data) {
            match kind.as_str() {
                "size" => {
                    let (cols, rows): (usize, usize) = (words[0].parse().unwrap(), words[1].parse().unwrap());
                    match (&mut screen, &mut term) {
                        (Some(screen), Some(term)) => {
                            screen.resize(rows, cols);
                            term.resize(cols as u16, rows as u16);
                        }
                        _ => {
                            screen = Some(Screen::sized(rows, cols));
                            term = Some(Term::new(Config { cols: cols as u16, rows: rows as u16, ..Config::default() }));
                        }
                    }
                }
                "out" => {
                    let (Some(screen), Some(term)) = (&mut screen, &mut term) else { continue };
                    let start = at;
                    screen.feed(&bytes, &|index| start + index, &mut |_| {});
                    term.feed(&bytes);
                    at += bytes.len();
                    pieces += 1;
                    let (want, got) = (model(screen), mine(term));
                    if want != got {
                        bad += 1;
                        if std::env::var_os("ORACLE_ALL").is_some() && shown.is_empty() {
                            shown.push(format!("  all lines at piece {pieces}:\n    reference {want:?}\n    mine   {got:?}"));
                        }
                        if shown.len() < 3 {
                            let diff: Vec<String> = (0..want.len().max(got.len()))
                                .filter(|index| want.get(*index) != got.get(*index))
                                .take(4)
                                .map(|index| format!("    reference {:?}\n    mine   {:?}", want.get(index), got.get(index)))
                                .collect();
                            shown.push(format!("  piece {pieces} (bytes {start}..{at}):\n{}", diff.join("\n")));
                        }
                    }
                }
                _ => {}
            }
        }
        total += pieces;
        differ += bad;
        println!("{} pieces {pieces} differ {bad}", path.file_name().unwrap().to_string_lossy());
        for line in shown {
            println!("{line}");
        }
    }
    println!("total pieces {total} differ {differ}");
}
