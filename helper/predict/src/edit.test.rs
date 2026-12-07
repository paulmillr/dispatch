use super::{Edit, edit, plain, shows};
use crate::input::{Action, decode};
use crate::session::{SESSIONS, read};
use term::{Attr, Config, Profile, Snapshot, Term};

/// The row and cursor the program showed after a key against the guess made before it: (session, key, typed text of
/// the row before, after as guessed, after as shown) when they differ.
type Miss = (String, usize, String, String, String);

fn text(snapshot: &Snapshot, id: u64) -> Option<String> {
    let rows = &snapshot.buffers[usize::from(snapshot.frame.display.alt)];
    let row = rows.iter().find(|row| row.id == id)?;
    Some(visible(&row.line))
}

fn visible(line: &term::Line) -> String {
    let cells = line.cells.iter().filter(|cell| !matches!(cell.wide, term::Wide::Tail | term::Wide::Spacer));
    cells.map(|&cell| if cell.text == 0 { " ".into() } else { line.text(cell) }).collect::<String>().trim_end().into()
}

/// Every key typed one at a time into a program that echoes (not the secret ones): the guess made on the row the cursor
/// was on, from where typing began on it (a barrier key or another row starts again), against what the program showed
/// once it had answered (every key's echo arrives before the next key in these recordings). Returns per session: keys,
/// guesses, and the guesses that differ.
fn replay() -> Vec<(String, usize, usize, Vec<Miss>)> {
    let mut out = Vec::new();
    for name in SESSIONS {
        let (mut term, mut start, mut guess, mut keys, mut guessed, mut misses) = (None::<Term>, None::<(u64, usize)>, None, 0, 0, Vec::new());
        let check = |term: &Term, guess: Option<(usize, u64, String, Edit)>, misses: &mut Vec<Miss>| {
            let Some((key, id, before, edit)) = guess else { return };
            let snapshot = term.snapshot();
            let display = &snapshot.frame.display;
            let row = &snapshot.buffers[usize::from(display.alt)][usize::from(display.y)];
            let shown = format!("{}|{}", text(&snapshot, id).unwrap_or_default(), if row.id == id { usize::from(display.x) } else { usize::MAX });
            let guessed = format!("{}|{}", visible(&edit.after), edit.x);
            let same = text(&snapshot, id).is_some() && row.id == id && usize::from(display.x) == edit.x && {
                let line = &snapshot.buffers[usize::from(display.alt)].iter().find(|row| row.id == id).unwrap().line;
                (0..line.cells.len()).all(|x| shows(line, x, &edit.after, x))
            };
            if !same {
                misses.push((name.to_string(), key, before, guessed, shown));
            }
        };
        for record in read(name) {
            match record.kind.as_str() {
                "size" if term.is_none() => term = Some(Term::new(Config { cols: record.size.0, rows: record.size.1, ..Config::default() })),
                "size" => drop(term.as_mut().unwrap().resize(record.size.0, record.size.1)),
                "out" => drop(term.as_mut().unwrap().feed(&record.bytes)),
                "key" | "secret" => {
                    let term = term.as_ref().unwrap();
                    check(term, guess.take(), &mut misses);
                    keys += 1;
                    let actions = decode(&record.bytes);
                    let snapshot = term.snapshot();
                    let display = &snapshot.frame.display;
                    let row = &snapshot.buffers[usize::from(display.alt)][usize::from(display.y)];
                    let x = usize::from(display.x);
                    let [action] = &actions[..] else { start = None; continue };
                    if *action == Action::Barrier || record.kind == "secret" {
                        start = None;
                        continue;
                    }
                    let from = start.filter(|s| s.0 == row.id).map_or(x, |s| s.1);
                    start = Some((row.id, from));
                    let found = edit(&row.line, x, from, action, &Attr::default(), Config::default().profile);
                    // The fast path writes what the terminal writes, with either profile's widths.
                    for profile in [Profile::GHOSTTY, Profile::MOSH] {
                        let (fast, reference) = (edit(&row.line, x, from, action, &Attr::default(), profile), plain(&row.line, x, from, action, &Attr::default(), profile));
                        assert_eq!(fast, reference, "{name} key {keys}");
                    }
                    match found {
                        Some(edit) => {
                            guessed += 1;
                            guess = Some((keys, row.id, format!("{}|{x}", visible(&row.line)), edit));
                        }
                        None => start = None,
                    }
                }
                _ => {}
            }
        }
        check(term.as_ref().unwrap(), guess.take(), &mut misses);
        out.push((name.to_string(), keys, guessed, misses));
    }
    out
}

#[test]
fn guesses_are_what_line_editors_echo() {
    let found = replay();
    for (name, keys, guessed, misses) in &found {
        eprintln!("{name}: {keys} keys, {guessed} guessed, {} differ", misses.len());
        for miss in misses.iter().take(6) {
            eprintln!("  key {}: before {:?}\n    guess {:?}\n    shown {:?}", miss.1, miss.2, miss.3, miss.4);
        }
    }
    let table: Vec<(&str, usize, usize, usize)> = found.iter().map(|f| (f.0.as_str(), f.1, f.2, f.3.len())).collect();
    // (session, keys, guessed, guesses the program did not echo as guessed). Every line editor's own echo is guessed
    // right; what differs is not a line editor's echo, and the predictor shows none of it (the first key after a barrier
    // is never drawn before the program echoes one) or takes it back:
    // - the first key after a barrier key or of a session: vim's `i` and `:`, nano's first (its cursor still on the help
    //   bar as it drew) and its answer to "Save modified buffer?", tmux's commands after its prefix;
    // - tmux: the second client's text arriving between our keys;
    // - fish: autosuggestions right of the cursor (typed text replaces them; guessed as inserted before them);
    // - zsh without a configuration has no binding for Delete: `ESC [ 3` is dropped and `~` inserted;
    // - a tty's own echo (cat; python's input() without readline): cursor keys and Delete echo as `^[[D`, a wide character
    //   is erased one column, text typed over old text replaces it.
    let expected = vec![
        ("bash-edit", 71, 64, 0), ("wide", 236, 227, 0), ("bash-secret", 181, 134, 0), ("whiptail", 15, 0, 0), ("zsh", 38, 35, 0),
        ("fish", 45, 42, 25), ("dash", 22, 20, 0), ("python", 40, 37, 0), ("vim", 45, 41, 2), ("nano", 27, 25, 2),
        ("tmux", 81, 73, 3), ("fuzz-bash", 274, 226, 0), ("fuzz-zsh", 316, 271, 11), ("fuzz-fish", 289, 224, 0),
        ("fuzz-python", 281, 241, 25), ("fuzz-cat", 245, 212, 40), ("fuzz-vim", 293, 262, 1),
    ];
    assert_eq!(table, expected);
}

/// A row as typed into: each cell's text (a wide character's second cell `_`), `|` at the cursor.
fn cells(line: &term::Line, x: usize) -> String {
    let text = |at: usize| match line.cells[at].wide {
        term::Wide::Tail => "_".to_string(),
        _ if line.cells[at].text == 0 => " ".into(),
        _ => line.text(line.cells[at]),
    };
    let mut out: Vec<String> = (0..line.cells.len()).map(text).collect();
    out.insert(x, "|".into());
    out.concat().trim_end().into()
}

/// Edits around wide characters, with either profile: a wide character takes two columns (its second cell blank), moves
/// the cursor by two, an insert moves the rest by two; Backspace, Delete, Left and Right go by the width of the
/// character they cross; nothing is guessed that reaches the last column (where terminals wrap a wide character their
/// own ways), nor text of no width (a combining mark).
#[test]
fn wide_characters_take_their_width() {
    let cases: [(&str, usize, Action, Option<&str>); 13] = [
        ("ab日cd", 6, Action::Text("中".into()), Some("ab日_cd中_|")),
        ("ab日cd", 4, Action::Text("中".into()), Some("ab日_中_|cd")),
        ("ab日cd", 2, Action::Text("x".into()), Some("abx|日_cd")),
        ("ab日cd", 4, Action::Back, Some("ab|cd")),
        ("ab日cd", 2, Action::Delete, Some("ab|cd")),
        ("ab日cd", 6, Action::Back, Some("ab日_c|")),
        ("ab日cd", 4, Action::Left, Some("ab|日_cd")),
        ("ab日cd", 2, Action::Right, Some("ab日_|cd")),
        ("ab日cd", 6, Action::Text("\u{301}".into()), None),
        ("abcdefghi", 9, Action::Text("中".into()), Some("abcdefghi中_|")),
        ("abcdefghi", 9, Action::Text("x".into()), Some("abcdefghix|")),
        ("abcdefghij", 10, Action::Text("中".into()), None),
        ("abcdefghijk", 11, Action::Text("x".into()), None),
    ];
    for profile in [Profile::GHOSTTY, Profile::MOSH_SERVER] {
        let found: Vec<Option<String>> = cases.iter().map(|(text, x, action, _)| {
            let mut term = Term::new(Config { cols: 12, rows: 1, scrollback: 0, profile, ..Config::default() });
            term.feed(text.as_bytes());
            let snapshot = term.snapshot();
            edit(&snapshot.buffers[0][0].line, *x, 0, action, &Attr::default(), profile).map(|edit| cells(&edit.after, edit.x))
        }).collect();
        let expected: Vec<Option<String>> = cases.iter().map(|case| case.3.map(String::from)).collect();
        assert_eq!(found, expected, "{profile:?}");
    }
}
