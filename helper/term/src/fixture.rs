//! Reads fixtures/*.stream (tests and the benchmark): records, each a header line `KIND WORD...` and, for kinds that
//! carry bytes (`out`, `in`, `text`, `zlib`: header `KIND N`), N bytes and a newline. corpus.py and herdr.py write them.

pub struct Record {
    pub kind: String,
    pub words: Vec<String>,
    pub bytes: Vec<u8>,
}

impl Record {
    pub fn number(&self, index: usize) -> usize {
        self.words[index].parse().unwrap()
    }
}

pub fn read(name: &str) -> Vec<Record> {
    file(&format!("{}/fixtures/{name}", env!("CARGO_MANIFEST_DIR")))
}

/// A stream file anywhere.
pub fn file(path: &str) -> Vec<Record> {
    let data = std::fs::read(path).unwrap_or_else(|error| panic!("{path}: {error}"));
    let (mut out, mut at) = (Vec::new(), 0);
    while at < data.len() {
        let end = at + data[at..].iter().position(|byte| *byte == b'\n').unwrap();
        let line = String::from_utf8(data[at..end].to_vec()).unwrap();
        let mut words: Vec<String> = line.split(' ').map(str::to_string).collect();
        let kind = words.remove(0);
        at = end + 1;
        let mut bytes = Vec::new();
        if matches!(kind.as_str(), "out" | "in" | "text" | "zlib") {
            let count: usize = words[0].parse().unwrap();
            bytes = data[at..at + count].to_vec();
            at += count + 1;
        }
        out.push(Record { kind, words, bytes });
    }
    out
}

/// xorshift64*: a fixed seed, the same run every time (the tests'; the benchmark includes this file too).
#[allow(dead_code)]
pub struct Random(pub u64);

#[allow(dead_code)]
impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545F4914F6CDD1D)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

/// The recorded streams, each a different kind of output: from the replay corpus (corpus.py) and from commands with long
/// lines run in a pty (pty.py: a source file, minified JSON).
pub const STREAMS: [&str; 7] = ["codex", "claude", "seq", "yes", "shell", "source", "json"];

