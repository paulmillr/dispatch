//! Test data access: fixture files (this crate's `fixtures/`, the interop captures, the spec) and hex.

use crate::transport::Role;
use std::path::PathBuf;

/// A file relative to this crate's directory.
pub fn read(path: &str) -> String {
    let full = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(path);
    std::fs::read_to_string(&full).unwrap_or_else(|e| panic!("{}: {e}", full.display()))
}

/// Hex digits (any case, whitespace ignored) as bytes; `-` is the empty string.
pub fn hex(text: &str) -> Vec<u8> {
    let digits: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace() && *b != b'-').collect();
    digits.chunks(2).map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap()).collect()
}

/// Lines of a vector file starting with `kind`, split into their remaining words.
pub fn vectors<'a>(text: &'a str, kind: &'a str) -> impl Iterator<Item = Vec<&'a str>> + 'a {
    text.lines().filter_map(move |l| l.strip_prefix(kind)?.strip_prefix(' ').map(|r| r.split(' ').collect()))
}

/// Deterministic test randomness (SplitMix64).
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Uniform in 0..n.
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    pub fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }

    /// Random bytes of a random length below `max`.
    pub fn blob(&mut self, max: u64) -> Vec<u8> {
        let n = self.below(max) as usize;
        self.bytes(n)
    }
}

/// One datagram of the spec's worked example (section 16), layer by layer: the datagram, its plaintext after OCB and
/// its message after zlib.
pub struct Layers {
    pub number: usize,
    pub datagram: Vec<u8>,
    pub plaintext: Vec<u8>,
    pub message: Vec<u8>,
}

/// The worked example's key (section 16.5) and every datagram it shows layer by layer, read from spec.md itself.
pub fn example() -> ([u8; 16], Vec<Layers>) {
    let spec = read("spec.md");
    let line = spec.lines().find(|l| l.starts_with("- Key (connect line):")).unwrap();
    let key = hex(line.split('`').nth(3).unwrap()).try_into().unwrap();
    let layers = spec.split("#### Datagram ").skip(1).map(|part| {
        let number = part.split(',').next().unwrap().parse().unwrap();
        let block = part.split("```").nth(1).unwrap();
        let section = |title: &str| hex(block.split(title).nth(1).unwrap().split_once(":\n").unwrap().1.split("\n\n").next().unwrap());
        Layers { number, datagram: section("datagram ("), plaintext: section("plaintext after OCB ("), message: section("message after zlib (") }
    }).collect();
    (key, layers)
}

/// One line of an interop capture (helper/interop/fixtures, format in its PROVENANCE.md); times in microseconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// `side` sent datagram `id`: from, to as that side saw them, the IP TOS byte, the payload.
    Send { at: u64, id: usize, side: Role, from: String, to: String, tos: u8, data: Vec<u8> },
    /// `side` received datagram `id`.
    Recv { at: u64, id: usize, side: Role, from: String, to: String, tos: u8 },
    Keys { at: u64, data: Vec<u8> },
    Size { at: u64, cols: u16, rows: u16 },
    Other,
}

pub struct Capture {
    pub name: String,
    /// `MOSH_KEY` as recorded.
    pub key: String,
    pub lines: Vec<Line>,
}

impl Capture {
    /// The datagrams `side` sent, in order.
    pub fn sent(&self, side: Role) -> Vec<&[u8]> {
        self.lines.iter().filter_map(|l| match l {
            Line::Send { side: s, data, .. } if *s == side => Some(&data[..]),
            _ => None,
        }).collect()
    }
}

/// Every capture in helper/interop/fixtures, by name.
pub fn captures() -> Vec<Capture> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../interop/fixtures");
    let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|n| n.ends_with(".txt")).collect();
    names.sort();
    assert!(!names.is_empty(), "no captures in {}", dir.display());
    names.into_iter().map(|name| {
        let text = std::fs::read_to_string(dir.join(&name)).unwrap();
        let key = text.lines().find_map(|l| l.strip_prefix("key ")).unwrap().to_string();
        let side = |s: &str| if s == "client" { Role::Client } else { Role::Server };
        let lines = text.lines().filter(|l| l.starts_with(|c: char| c.is_ascii_digit())).map(|l| {
            let w: Vec<&str> = l.split(' ').collect();
            let at = w[0].parse().unwrap();
            match w[1] {
                "send" => Line::Send { at, id: w[2].parse().unwrap(), side: side(w[3]), from: w[4].into(), to: w[5].into(), tos: hex(w[6])[0], data: hex(w[7]) },
                "recv" => Line::Recv { at, id: w[2].parse().unwrap(), side: side(w[3]), from: w[4].into(), to: w[5].into(), tos: hex(w[6])[0] },
                "keys" => Line::Keys { at, data: hex(w[2]) },
                "size" => Line::Size { at, cols: w[2].parse().unwrap(), rows: w[3].parse().unwrap() },
                _ => Line::Other,
            }
        }).collect();
        Capture { name: name.trim_end_matches(".txt").into(), key, lines }
    }).collect()
}

/// A row of the spec's table of every datagram of the worked example (section 16.5).
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub number: usize,
    pub ms: f64,
    pub from: Role,
    pub seq: u64,
    pub len: usize,
    pub stamp: u64,
    pub reply: u64,
    pub base: u64,
    pub target: u64,
    pub ack: u64,
    pub floor: u64,
    pub diff: String,
}

pub fn example_table() -> Vec<Row> {
    let spec = read("spec.md");
    let table = spec.split("### 16.5").nth(1).unwrap();
    table.lines().filter(|l| l.starts_with("| ") && l[2..].starts_with(|c: char| c.is_ascii_digit())).map(|l| {
        let c: Vec<&str> = l.split('|').map(str::trim).collect();
        let n = |i: usize| if c[i] == "2^64-1" { u64::MAX } else { c[i].parse().unwrap() };
        Row {
            number: c[1].parse().unwrap(),
            ms: c[2].parse().unwrap(),
            from: if c[3] == "c2s" { Role::Client } else { Role::Server },
            seq: n(4),
            len: c[5].parse().unwrap(),
            stamp: n(6),
            reply: n(7),
            base: n(8),
            target: n(9),
            ack: n(10),
            floor: n(11),
            diff: c[12].to_string(),
        }
    }).collect()
}

impl Capture {
    /// Every message `side` sent, decrypted, reassembled in send order and inflated with this crate's own decoders.
    pub fn messages(&self, side: Role) -> Vec<Vec<u8>> {
        use crate::{aes::Aes128, datagram, fragment, ocb::Ocb};
        let key = crate::mosh::Key::parse(&self.key).unwrap();
        let ocb = Ocb::new(Aes128::new(&key.0).unwrap(), 16);
        let mut assembler = fragment::Assembler::new(1, usize::MAX);
        let mut plain = Vec::new();
        self.sent(side).into_iter().filter_map(|data| {
            let d = datagram::decode(&ocb, 2, data, &mut plain).unwrap();
            let compressed = assembler.add(fragment::Fragment::decode(d.payload).unwrap()).unwrap()?;
            let mut message = Vec::new();
            crate::zlib::inflate(&compressed, crate::mosh::MESSAGE, &mut message).unwrap();
            Some(message)
        }).collect()
    }
}
