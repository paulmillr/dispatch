//! JSON for herdr's lines: a reader that lays a document out as one flat list of nodes in document order (no
//! allocation per container; strings stay in the input unless they hold escapes), and string quoting for writing.
use crate::{Error, simd};

/// A parsed document.
#[derive(Debug)]
pub struct Json<'a> {
    text: &'a [u8],
    /// Strings that held escapes, unescaped.
    decoded: Vec<u8>,
    nodes: Vec<Node>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Null,
    Bool,
    Number,
    String,
    Array,
    Object,
}

/// A string or number: its bytes (`start..end` of the text, or of `decoded` when `decoded`); a container: `end` is
/// the index of the node after its last descendant; an object's children are key, value, key, value...
#[derive(Clone, Copy, Debug)]
struct Node {
    kind: Kind,
    /// Bools: true. Strings: in `decoded`.
    flag: bool,
    start: u32,
    end: u32,
}

/// A node of a document.
#[derive(Clone, Copy, Debug)]
pub struct Value<'a> {
    json: &'a Json<'a>,
    at: u32,
}

/// The items of an array (or the keys and values of an object, alternating).
#[derive(Clone, Debug, Default)]
pub struct Items<'a> {
    json: Option<&'a Json<'a>>,
    at: u32,
    end: u32,
}

impl<'a> Iterator for Items<'a> {
    type Item = Value<'a>;
    fn next(&mut self) -> Option<Value<'a>> {
        let json = self.json.filter(|_| self.at < self.end)?;
        let value = Value { json, at: self.at };
        self.at = value.next();
        Some(value)
    }
}

pub fn parse(bytes: &[u8]) -> Result<Json<'_>, Error> {
    parse_with(bytes, simd::find)
}

/// `parse` with the string scan given: `simd::plain::find` is the reference path. One value at a time, without
/// recursion: the open container and whether it is an object live in locals, the containers around it are linked
/// through their nodes (an open container's `end` holds its parent's index, `NONE` above the root).
pub fn parse_with<F: Fn(&[u8], u8, u8) -> Option<usize>>(
    text: &[u8],
    find: F,
) -> Result<Json<'_>, Error> {
    // Indexes fit a u32, and no node index is NONE.
    if text.len() >= NONE as usize {
        return Err(Error::Malformed);
    }
    // Compact JSON holds a node per 8 bytes or more (herdr snapshots: 8.4): one allocation for most documents.
    let mut nodes = Vec::with_capacity(text.len() / 6 + 4);
    let mut decoded = Vec::new();
    let (mut open, mut object, mut depth) = (NONE, false, 0);
    let mut at = skip(text, 0);
    'value: loop {
        match *text.get(at).ok_or(Error::Malformed)? {
            first @ (b'{' | b'[') => {
                // Callers walk documents recursively (herdr's layouts): this bounds their stack.
                if depth == 64 {
                    return Err(Error::Malformed);
                }
                depth += 1;
                object = first == b'{';
                let kind = if object { Kind::Object } else { Kind::Array };
                nodes.push(Node::new(kind, false, 0, open as usize));
                open = nodes.len() as u32 - 1;
                at = skip(text, at + 1);
                if text.get(at) != Some(if object { &b'}' } else { &b']' }) {
                    if object {
                        at = key(text, at, &find, &mut nodes, &mut decoded)?;
                    }
                    continue 'value;
                }
                // Empty: closed below.
            }
            b'"' => at = quoted(text, at, &find, &mut nodes, &mut decoded)?,
            b'-' | b'0'..=b'9' => {
                let length = text[at..]
                    .iter()
                    .take_while(|b| matches!(b, b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9'))
                    .count();
                nodes.push(Node::new(Kind::Number, false, at, at + length));
                at += length;
            }
            first => {
                let (word, kind, flag) = match first {
                    b't' => (&b"true"[..], Kind::Bool, true),
                    b'f' => (&b"false"[..], Kind::Bool, false),
                    b'n' => (&b"null"[..], Kind::Null, false),
                    _ => return Err(Error::Malformed),
                };
                if !text[at..].starts_with(word) {
                    return Err(Error::Malformed);
                }
                nodes.push(Node::new(kind, flag, at, at + word.len()));
                at += word.len();
            }
        }
        // After a value: commas and closing brackets until the next value, or the end.
        loop {
            if open == NONE {
                if skip(text, at) != text.len() {
                    return Err(Error::Malformed);
                }
                return Ok(Json {
                    text,
                    decoded,
                    nodes,
                });
            }
            match text.get(at) {
                Some(b',') => {
                    at = skip(text, at + 1);
                    if object {
                        at = key(text, at, &find, &mut nodes, &mut decoded)?;
                    }
                    continue 'value;
                }
                Some(b'}') if object => {}
                Some(b']') if !object => {}
                Some(b) if *b <= b' ' => {
                    at = skip(text, at);
                    continue;
                }
                _ => return Err(Error::Malformed),
            }
            at += 1;
            depth -= 1;
            let end = nodes.len() as u32;
            open = std::mem::replace(&mut nodes[open as usize].end, end);
            object = open != NONE && nodes[open as usize].kind == Kind::Object;
        }
    }
}

const NONE: u32 = u32::MAX;

impl Node {
    fn new(kind: Kind, flag: bool, start: usize, end: usize) -> Node {
        let (start, end) = (start as u32, end as u32);
        Node {
            kind,
            flag,
            start,
            end,
        }
    }
}

impl<'a> Json<'a> {
    pub fn root(&'a self) -> Value<'a> {
        Value { json: self, at: 0 }
    }
}

/// The index of the first byte at or after `at` that is not white space (leniently, any control byte too).
#[inline(always)]
// The range only bounds the steps (one per byte left); this form compiles to the fewest instructions of those tried.
#[allow(clippy::mut_range_bound)]
fn skip(text: &[u8], mut at: usize) -> usize {
    for _ in at..text.len() {
        if text[at] > b' ' {
            break;
        }
        at += 1;
    }
    at
}

/// An object's key at `at` and its colon; returns where its value starts.
#[inline(always)]
fn key<F: Fn(&[u8], u8, u8) -> Option<usize>>(
    text: &[u8],
    at: usize,
    find: &F,
    nodes: &mut Vec<Node>,
    decoded: &mut Vec<u8>,
) -> Result<usize, Error> {
    if text.get(at) != Some(&b'"') {
        return Err(Error::Malformed);
    }
    let at = skip(text, quoted(text, at, find, nodes, decoded)?);
    if text.get(at) != Some(&b':') {
        return Err(Error::Malformed);
    }
    Ok(skip(text, at + 1))
}

/// The string whose opening quote is at `at`: its bytes in the text, or unescaped into `decoded`. Returns the index
/// after its closing quote.
#[inline(always)]
fn quoted<F: Fn(&[u8], u8, u8) -> Option<usize>>(
    text: &[u8],
    at: usize,
    find: &F,
    nodes: &mut Vec<Node>,
    decoded: &mut Vec<u8>,
) -> Result<usize, Error> {
    let start = at + 1;
    let mut at = start;
    let mut from = None;
    for _ in 0..text.len() {
        let end = at + find(&text[at..], b'"', b'\\').ok_or(Error::Malformed)?;
        if text[end] == b'"' {
            nodes.push(match from {
                None => Node::new(Kind::String, false, start, end),
                Some(from) => {
                    decoded.extend_from_slice(&text[at..end]);
                    Node::new(Kind::String, true, from, decoded.len())
                }
            });
            return Ok(end + 1);
        }
        from.get_or_insert(decoded.len());
        decoded.extend_from_slice(&text[at..end]);
        at = end + 2 + escape(text, end + 1, decoded)?;
    }
    Err(Error::Malformed)
}

/// The escape whose letter is at `at`, appended to `decoded`; returns how many bytes after the letter it used.
fn escape(text: &[u8], at: usize, decoded: &mut Vec<u8>) -> Result<usize, Error> {
    let simple = match text.get(at).ok_or(Error::Malformed)? {
        b'"' => b'"',
        b'\\' => b'\\',
        b'/' => b'/',
        b'b' => 8,
        b'f' => 12,
        b'n' => b'\n',
        b'r' => b'\r',
        b't' => b'\t',
        b'u' => {
            let hex = |at: usize| {
                let digits = std::str::from_utf8(text.get(at..at + 4)?).ok()?;
                u32::from_str_radix(digits, 16)
                    .ok()
                    .filter(|_| digits.bytes().all(|b| b.is_ascii_hexdigit()))
            };
            let unit = hex(at + 1).ok_or(Error::Malformed)?;
            let (scalar, used) =
                if (0xd800..0xdc00).contains(&unit) && text.get(at + 5..at + 7) == Some(b"\\u") {
                    let low = hex(at + 7)
                        .filter(|low| (0xdc00..0xe000).contains(low))
                        .ok_or(Error::Malformed)?;
                    (0x10000 + ((unit - 0xd800) << 10) + (low - 0xdc00), 10)
                } else {
                    (unit, 4)
                };
            let scalar = char::from_u32(scalar).ok_or(Error::Malformed)?;
            decoded.extend_from_slice(scalar.encode_utf8(&mut [0; 4]).as_bytes());
            return Ok(used);
        }
        _ => return Err(Error::Malformed),
    };
    decoded.push(simple);
    Ok(0)
}

impl<'a> Value<'a> {
    fn node(self) -> Node {
        self.json.nodes[self.at as usize]
    }
    /// The index of the node after this one and its descendants.
    fn next(self) -> u32 {
        match self.node().kind {
            Kind::Array | Kind::Object => self.node().end,
            _ => self.at + 1,
        }
    }
    pub fn kind(self) -> Kind {
        self.node().kind
    }
    /// A string's bytes (unescaped), a number's text; None for anything else.
    pub fn bytes(self) -> Option<&'a [u8]> {
        let node = self.node();
        let source = if node.flag {
            &self.json.decoded[..]
        } else {
            self.json.text
        };
        matches!(node.kind, Kind::String | Kind::Number)
            .then(|| &source[node.start as usize..node.end as usize])
    }
    pub fn str(self) -> Option<&'a str> {
        std::str::from_utf8(self.bytes().filter(|_| self.kind() == Kind::String)?).ok()
    }
    fn number(self) -> Option<&'a str> {
        std::str::from_utf8(self.bytes().filter(|_| self.kind() == Kind::Number)?).ok()
    }
    pub fn u64(self) -> Option<u64> {
        self.number()?.parse().ok()
    }
    pub fn f64(self) -> Option<f64> {
        self.number()?.parse().ok()
    }
    pub fn bool(self) -> Option<bool> {
        (self.kind() == Kind::Bool).then(|| self.node().flag)
    }
    pub fn is_null(self) -> bool {
        self.kind() == Kind::Null
    }
    /// An array's items, or an object's keys and values alternating; nothing for anything else.
    pub fn array(self) -> Items<'a> {
        match self.kind() {
            Kind::Array | Kind::Object => Items {
                json: Some(self.json),
                at: self.at + 1,
                end: self.node().end,
            },
            _ => Items::default(),
        }
    }
    pub fn get(self, key: &str) -> Option<Value<'a>> {
        let (nodes, key) = (&self.json.nodes, key.as_bytes());
        let object = nodes[self.at as usize];
        if object.kind != Kind::Object {
            return None;
        }
        let mut at = self.at as usize + 1;
        for _ in 0..nodes.len() {
            let name = *nodes.get(at).filter(|_| at < object.end as usize)?;
            let value = Value {
                json: self.json,
                at: at as u32 + 1,
            };
            let source = if name.flag {
                &self.json.decoded[..]
            } else {
                self.json.text
            };
            let length = (name.end - name.start) as usize;
            if length == key.len() && &source[name.start as usize..name.end as usize] == key {
                return Some(value);
            }
            at = value.next() as usize;
        }
        None
    }
}

/// `text` as a JSON string, appended to `out`: quote, backslash and control characters escaped as serde_json does.
pub fn string(out: &mut Vec<u8>, text: &[u8]) {
    out.push(b'"');
    for byte in text {
        match byte {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\t' => out.extend_from_slice(b"\\t"),
            8 => out.extend_from_slice(b"\\b"),
            12 => out.extend_from_slice(b"\\f"),
            0..0x20 => out.extend_from_slice(format!("\\u{byte:04x}").as_bytes()),
            _ => out.push(*byte),
        }
    }
    out.push(b'"');
}

#[cfg(test)]
#[path = "json.test.rs"]
mod tests;
