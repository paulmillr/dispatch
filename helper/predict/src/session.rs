//! Reads fixtures/*.session (tests and the benchmark): a `command` line, then records, each a header line
//! `KIND N MICROSECONDS` and N bytes and a newline (`size COLUMNS ROWS MICROSECONDS` has none). fixtures/sessions.py and
//! fixtures/record write them.

pub struct Record {
    /// `size`, `out` (the program's output), `key` (typed), `secret` (typed into a prompt that does not echo), `reply`
    /// (the terminal's answer to a query), `other` (typed by a second client of the same program).
    pub kind: String,
    pub at: u64,
    pub bytes: Vec<u8>,
    pub size: (u16, u16),
}

pub fn read(name: &str) -> Vec<Record> {
    let path = format!("{}/fixtures/{name}.session", env!("CARGO_MANIFEST_DIR"));
    file(&path)
}

pub fn file(path: &str) -> Vec<Record> {
    let data = std::fs::read(path).unwrap_or_else(|error| panic!("{path}: {error}"));
    let (mut out, mut at) = (Vec::new(), 0);
    while at < data.len() {
        let end = at + data[at..].iter().position(|byte| *byte == b'\n').unwrap();
        let words: Vec<String> = String::from_utf8_lossy(&data[at..end]).split(' ').map(str::to_string).collect();
        at = end + 1;
        let number = |index: usize| words[index].parse::<u64>().unwrap();
        match words[0].as_str() {
            "command" => {}
            "size" => out.push(Record { kind: words[0].clone(), at: number(3), bytes: Vec::new(), size: (number(1) as u16, number(2) as u16) }),
            _ => {
                let count = number(1) as usize;
                out.push(Record { kind: words[0].clone(), at: number(2), bytes: data[at..at + count].to_vec(), size: (0, 0) });
                at += count + 1;
            }
        }
    }
    out
}

/// Every recorded session: line editors and programs a person types into, wide characters, prompts that do not echo, a
/// multiplexer with a second client, random keys into line editors.
pub const SESSIONS: [&str; 17] = [
    "bash-edit", "wide", "bash-secret", "whiptail", "zsh", "fish", "dash", "python", "vim", "nano", "tmux", "fuzz-bash", "fuzz-zsh",
    "fuzz-fish", "fuzz-python", "fuzz-cat", "fuzz-vim",
];

/// Agents typed into (the term crate's recordings, timing assumed: fixtures/apps.py).
pub const APPS: [&str; 3] = ["app-codex", "app-claude", "app-pi"];

/// Real command lines: mc alone, bash with two clients, mc in a split tmux pane with two clients.
pub const COMMANDS: [&str; 3] = ["mc", "shared-bash", "shared-mc"];
