//! A recorded session (fixtures/*.txt, format in fixtures/PROVENANCE.md) read back whole.

use ssp::mosh::Key;
use ssp::transport::Role;
use std::path::{Path, PathBuf};

/// What the client's terminal showed at one moment: size, cursor, title and every row as tmux rendered it (SGR kept;
/// the pen carries from row to row, trailing spaces trimmed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shot {
    pub size: (u16, u16),
    pub cursor: (u16, u16),
    pub visible: bool,
    pub title: String,
    pub rows: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// `side` sent datagram `id` (addresses as `side` saw them).
    Send { id: usize, side: Role, from: String, to: String, tos: u8, data: Vec<u8> },
    /// `side` received datagram `id`.
    Recv { id: usize, side: Role, from: String, to: String, tos: u8 },
    /// Typed into the client's terminal.
    Keys(Vec<u8>),
    /// The client's terminal took this size.
    Size(u16, u16),
    Screen(Shot),
    Step(String),
    /// A profile's event began (kind, seconds) or ended.
    Begin(String, Option<u64>),
    End(String),
}

#[derive(Debug, Clone)]
pub struct Capture {
    pub name: String,
    pub key: Key,
    /// Header lines other than the key: (name, value).
    pub header: Vec<(String, String)>,
    /// (microseconds, event), in time order.
    pub events: Vec<(u64, Event)>,
}

impl Capture {
    pub fn read(path: &Path) -> Capture {
        let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let (mut header, mut events, mut shot) = (Vec::new(), Vec::new(), None::<(u64, Shot)>);
        for line in text.lines().filter(|line| !line.starts_with('#')) {
            let (first, rest) = line.split_once(' ').unwrap_or((line, ""));
            let Ok(at) = first.parse::<u64>() else {
                header.push((first.to_string(), rest.to_string()));
                continue;
            };
            let (kind, rest) = rest.split_once(' ').unwrap_or((rest, ""));
            let w: Vec<&str> = rest.split(' ').collect();
            let side = |s: &str| if s == "client" { Role::Client } else { Role::Server };
            // A screen is its line and the row and title lines after it at the same time.
            if !matches!(kind, "row" | "title") {
                events.extend(shot.take().map(|(at, shot)| (at, Event::Screen(shot))));
            }
            let event = match kind {
                "send" => Event::Send { id: w[0].parse().unwrap(), side: side(w[1]), from: w[2].into(), to: w[3].into(), tos: hex(w[4])[0], data: hex(w[5]) },
                "recv" => Event::Recv { id: w[0].parse().unwrap(), side: side(w[1]), from: w[2].into(), to: w[3].into(), tos: hex(w[4])[0] },
                "keys" => Event::Keys(hex(w[0])),
                "size" => Event::Size(w[0].parse().unwrap(), w[1].parse().unwrap()),
                "step" => Event::Step(rest.into()),
                // A kind may have several words (`pause server`); the seconds, when given, are the last one.
                "event" => match rest.rsplit_once(' ').and_then(|(kind, s)| Some((kind, s.parse().ok()?))) {
                    Some((kind, seconds)) => Event::Begin(kind.into(), Some(seconds)),
                    None => Event::Begin(rest.into(), None),
                },
                "end" => Event::End(rest.into()),
                "screen" => {
                    let n: Vec<u16> = w.iter().map(|s| s.parse().unwrap()).collect();
                    let last = events.iter().rev().find_map(|(_, e)| if let Event::Screen(s) = e { Some(s) } else { None });
                    let (mut rows, title) = last.map_or((Vec::new(), String::new()), |s| (s.rows.clone(), s.title.clone()));
                    rows.resize(usize::from(n[1]), String::new());
                    shot = Some((at, Shot { size: (n[0], n[1]), cursor: (n[2], n[3]), visible: n[4] == 1, title, rows }));
                    continue;
                }
                "row" => {
                    let (number, text) = rest.split_once(' ').unwrap_or((rest, ""));
                    shot.as_mut().unwrap().1.rows[number.parse::<usize>().unwrap()] = unescape(text);
                    continue;
                }
                "title" => {
                    shot.as_mut().unwrap().1.title = unescape(rest);
                    continue;
                }
                _ => panic!("{}: unknown line {line:?}", path.display()),
            };
            events.push((at, event));
        }
        events.extend(shot.map(|(at, shot)| (at, Event::Screen(shot))));
        let key = header.iter().position(|(name, _)| name == "key").map(|i| header.remove(i).1).expect("no key");
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        Capture { name, key: Key::parse(&key).expect("a session key"), header, events }
    }

    /// Every session of the corpus (fixtures/*.txt), by name.
    pub fn corpus() -> Vec<Capture> {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "txt")).collect();
        paths.sort();
        paths.iter().map(|p| Capture::read(p)).collect()
    }

    /// Each datagram's payload by id.
    pub fn payloads(&self) -> Vec<&[u8]> {
        let mut found: Vec<(usize, &[u8])> = self.events.iter().filter_map(|(_, e)| match e {
            Event::Send { id, data, .. } => Some((*id, &data[..])),
            _ => None,
        }).collect();
        found.sort_by_key(|f| f.0);
        found.into_iter().map(|f| f.1).collect()
    }
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
}

/// A row or title as written: `\xHH` back to its character.
fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("\\x") {
        out.push_str(&rest[..at]);
        out.push(char::from(u8::from_str_radix(&rest[at + 2..at + 4], 16).unwrap()));
        rest = &rest[at + 4..];
    }
    out + rest
}
