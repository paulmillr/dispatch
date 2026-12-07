//! A capture stores public bytes and one marker per secret value, never the secret's bytes or length.
use super::{Kind, invalid};
use messages::{api::{Envelope, Outcome, SCHEMA}, schema::{Atom, Schema}, wire::{self, Cursor}};
use std::{collections::BTreeMap, io};

pub(crate) mod schema;
use schema::Walks;
#[cfg(test)]
pub(crate) use schema::TEST_SCHEMA;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Step { Copy(usize), Sized(Plan), Secret(Atom) }
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Plan(Vec<Step>);

/// A secret's marker in place of its value: the empty or zero value of its kind.
fn zero(atom: Atom, out: &mut Vec<u8>) {
    match atom {
        Atom::Bytes => wire::bytes(out,&[]),
        Atom::Varint => wire::varint(out,0),
        Atom::Fixed(n) => out.extend(std::iter::repeat_n(0,n.into())),
        Atom::Value | Atom::Frame => unreachable!("never a secret marker (the walk refuses)"),
    }
}

impl Plan {
    fn copy(&mut self, n: usize) {
        if n == 0 { return }
        if let Some(Step::Copy(count)) = self.0.last_mut() { *count += n; } else { self.0.push(Step::Copy(n)); }
    }
    pub(crate) fn count(&self) -> usize {
        self.0.iter().map(|s|match s { Step::Copy(_) => 0,Step::Sized(p) => p.count(),Step::Secret(_) => 1 }).sum()
    }
    pub(crate) fn write(&self, out: &mut Vec<u8>) {
        wire::varint(out,self.0.len() as u64);
        for step in &self.0 {
            match step {
                Step::Copy(n) => { out.push(0);wire::varint(out,*n as u64); },
                Step::Sized(p) => { out.push(1);wire::sized(out,|out|p.write(out)); },
                Step::Secret(atom) => { out.push(2);out.push(match atom {
                    Atom::Bytes=>0,Atom::Varint=>1,Atom::Fixed(n)=>2+n.ilog2() as u8,Atom::Value|Atom::Frame=>unreachable!("never a secret marker"),
                }); },
            }
        }
    }
    fn read(bytes: &[u8], depth: u32) -> Option<Self> {
        // Both the envelope and its opaque value have a full wire depth budget.
        (depth <= wire::DEPTH * 2).then_some(())?;
        let mut c = Cursor::new(bytes);
        let mut steps = Vec::new();
        for _ in 0..c.count()? {
            steps.push(match c.byte()? {
                0 => Step::Copy(usize::try_from(c.varint()?).ok()?),
                1 => Step::Sized(Self::read(c.bytes()?,depth+1)?),
                2 => Step::Secret(match c.byte()? {
                    0=>Atom::Bytes,1=>Atom::Varint,n @ 2..=5=>Atom::Fixed(1 << (n-2)),_=>return None,
                }),
                _ => return None,
            });
        }
        (!c.more()).then_some(Self(steps))
    }
    pub(crate) fn decode(bytes: &[u8]) -> Option<Self> { Self::read(bytes,0) }
    pub(crate) fn apply(&self, bytes: &[u8]) -> Option<Vec<u8>> {
        let mut c = Cursor::new(bytes);
        let mut out = Vec::new();
        for step in &self.0 {
            match step {
                Step::Copy(n) => out.extend(c.take(*n)?),
                Step::Sized(p) => wire::bytes(&mut out,&p.apply(c.bytes()?)?),
                Step::Secret(atom) => { atom.take(&mut c)?;zero(*atom,&mut out); },
            }
        }
        (!c.more()).then_some(out)
    }
}


/// A typed value's public copy, using the same secret-field policy as frame recordings.
/// Unknown types, fields or malformed values are refused; live inputs are never changed.
pub fn public_value(name: &str, bytes: &[u8]) -> io::Result<Vec<u8>> {
    let form = SCHEMA.form(name).ok_or_else(|| invalid("recording refused unknown or malformed fields"))?;
    SCHEMA.root(Some(form),bytes,false,None,0).and_then(|plan| plan.apply(bytes))
        .ok_or_else(|| invalid("recording refused unknown or malformed fields"))
}

/// An envelope's public copy. A result requires its original command's (part, id).
/// This copies through the frame recorder, including nested secret scalars and their lengths.
pub fn public_envelope(envelope: &Envelope, result: Option<(u16,u16)>) -> io::Result<Envelope> {
    let mut recorder = Recorder::default();
    let known = match envelope {
        Envelope::Call(call) => SCHEMA.command((call.part,call.command)).is_some(),
        Envelope::Notify(notify) => SCHEMA.notify((notify.part,notify.notify)).is_some(),
        Envelope::Result(reply) => result.and_then(|id| SCHEMA.command(id).map(|_| {
            recorder.calls.insert((String::new(),false,reply.route,reply.call),id);
        })).is_some(),
        _ => true,
    };
    if !known { return Err(invalid("recording refused unknown or malformed fields")) }
    let mut bytes = Vec::new();
    wire::sized(&mut bytes,|out| envelope.write(out));
    let (_, bytes) = recorder.frame("",true,&bytes)?;
    let mut cursor = Cursor::new(&bytes);
    let body = cursor.bytes().ok_or_else(|| invalid("recording refused unknown or malformed fields"))?;
    Envelope::decode(body).ok_or_else(|| invalid("recording refused unknown or malformed fields"))
}

pub(crate) struct Recorder {
    schema: &'static Schema,
    open: BTreeMap<String,Kind>,
    calls: BTreeMap<(String,bool,u64,u64),(u16,u16)>,
    failed: bool,
}

impl Default for Recorder { fn default() -> Self { Self::new(&SCHEMA) } }
impl Recorder {
    pub(crate) fn new(schema: &'static Schema) -> Self { Self { schema,open:BTreeMap::new(),calls:BTreeMap::new(),failed:false } }
    pub(crate) fn open(&mut self, stream: &str, kind: Kind) { self.open.insert(stream.into(),kind); }
    pub(crate) fn close(&mut self, stream: &str) { self.open.remove(stream);self.calls.retain(|(s,..),_|s != stream); }
    pub(crate) fn frames(&self, stream: &str) -> bool { self.open.get(stream) == Some(&Kind::FRAMES) }
    pub(crate) fn check(&self) -> io::Result<()> {
        if self.failed { Err(invalid("recording refused unknown or malformed fields")) } else { Ok(()) }
    }
    pub(crate) fn frame(&mut self, stream: &str, incoming: bool, bytes: &[u8]) -> io::Result<(Vec<u8>,Vec<u8>)> {
        self.check()?;
        let result = (|| {
            let mut plan = Plan::default();
            for frame in super::frames(bytes)? {
                let mut c = Cursor::new(frame);
                let body = c.bytes()?;
                let mut payload = None;
                match Envelope::decode(body)? {
                    Envelope::Call(call) => {
                        let id = (call.part,call.command);
                        self.calls.insert((stream.into(),incoming,call.route,call.call),id);
                        let form = self.schema.command(id).map(|e|e.2);
                        (form.is_some() || call.params.is_empty()).then_some(())?;
                        payload = Some(form);
                    }
                    Envelope::Result(reply) => if let Outcome::Ok(data) = reply.outcome {
                        let id = self.calls.get(&(stream.into(),!incoming,reply.route,reply.call));
                        let form = id.and_then(|id|self.schema.command(*id)).and_then(|e|e.3);
                        (form.is_some() || data.is_empty()).then_some(())?;
                        payload = Some(form);
                    },
                    Envelope::Notify(n) => {
                        let form = self.schema.notify((n.part,n.notify));
                        (form.is_some() || n.data.is_empty()).then_some(())?;
                        payload = Some(form);
                    }
                    _ => {},
                }
                plan.0.push(Step::Sized(self.schema.root(self.schema.form("envelope"),body,false,payload,0)?));
            }
            if plan.count() == 0 { return Some((Vec::new(),bytes.to_vec())) }
            let mut args = Vec::new();plan.write(&mut args);
            Some((args,plan.apply(bytes)?))
        })();
        if result.is_none() { self.failed = true; }
        result.ok_or_else(||invalid("recording refused unknown or malformed fields"))
    }
}

/// Explicit public-corpus masking; all codecs remain in the current readers.
#[cfg(feature = "reader")]
pub(crate) mod text {
use std::{collections::HashSet,io};
#[derive(Clone,Copy)]
enum Hit {Needle,Uuid,Ipv4}
const KINDS: [&[u8]; 5] = [b"0123456789", b"abcdef", b"ghijklmnopqrstuvwxyz", b"ABCDEF", b"GHIJKLMNOPQRSTUVWXYZ"];

/// A replacement for `value` from the SplitMix64 stream of `seed`, drawn again until `taken` does not hold it. A
/// needle's letters and digits stay in their class (digits, a-f, g-z, A-F, G-Z) and other bytes stay: paths stay
/// paths, hex ids hex. A UUID gets new hex digits in its case (version and variant stay); an IPv4 address new octets
/// of the same digit count (a machine's address again: not 0, 127 or 224 and up first).
fn draw(value: &[u8], hit: Hit, seed: u64, taken: &HashSet<Vec<u8>>) -> Vec<u8> {
    let mut state = seed;
    let mut next = || {
        state = state.wrapping_add(0x9e3779b97f4a7c15);
        let mut draw = (state ^ (state >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        draw = (draw ^ (draw >> 27)).wrapping_mul(0x94d049bb133111eb);
        draw ^ (draw >> 31)
    };
    let hex: &[u8] = if value.iter().any(u8::is_ascii_uppercase) { b"0123456789ABCDEF" } else { b"0123456789abcdef" };
    for _ in 0.. {
        let replacement: Vec<u8> = match hit {
            Hit::Needle => value.iter().map(|byte| {
                KINDS.iter().find(|kind| kind.contains(byte)).map_or(*byte, |kind| kind[(next() % kind.len() as u64) as usize])
            }).collect(),
            Hit::Uuid => value.iter().enumerate().map(|(index, byte)| match index {
                8 | 13 | 14 | 18 | 19 | 23 => *byte,
                _ => hex[(next() % 16) as usize],
            }).collect(),
            Hit::Ipv4 => value.split(|byte| *byte == b'.').enumerate().map(|(index, octet)| {
                let (low, high) = [(0, 9), (10, 99), (100, 255)][octet.len() - 1];
                let mut number = low + next() % (high - low + 1);
                for _ in 0.. {
                    if index > 0 || !matches!(number, 0 | 127 | 224..) {
                        break;
                    }
                    number = low + next() % (high - low + 1);
                }
                number.to_string()
            }).collect::<Vec<_>>().join(".").into_bytes(),
        };
        if !taken.contains(&replacement) {
            return replacement;
        }
    }
    unreachable!()
}

fn alone(bytes: &[u8], at: usize, length: usize, join: Option<u8>) -> bool {
    let byte = |index: Option<usize>| index.and_then(|index| bytes.get(index)).copied();
    let continues = |next: Option<usize>, beyond: Option<usize>| byte(next).is_some_and(|next| {
        next.is_ascii_alphanumeric() || Some(next) == join && byte(beyond).is_some_and(|beyond| beyond.is_ascii_digit())
    });
    !continues(at.checked_sub(1), at.checked_sub(2)) && !continues(Some(at + length), Some(at + length + 1))
}

/// The length of a UUID (8-4-4-4-12 hex digits) at `at`.
fn uuid(bytes: &[u8], at: usize) -> Option<usize> {
    let text = bytes.get(at..at + 36)?;
    let shape = text.iter().enumerate().all(|(index, byte)| match index {
        8 | 13 | 18 | 23 => *byte == b'-',
        _ => byte.is_ascii_hexdigit(),
    });
    (shape && alone(bytes, at, 36, None)).then_some(36)
}

/// The length of a machine's IPv4 address at `at`: four decimal octets up to 255 without leading zeros, not inside a
/// longer dotted number (a version such as 1.2.3.4.5 or 2.1.283.4a4). 0.x, 127.x (loopback) and 224 and up name no
/// machine.
fn ipv4(bytes: &[u8], at: usize) -> Option<usize> {
    let (mut end, mut first) = (at, 0);
    for index in 0..4 {
        if index > 0 {
            (bytes.get(end) == Some(&b'.')).then_some(())?;
            end += 1;
        }
        let digits = bytes[end..].iter().take(4).take_while(|byte| byte.is_ascii_digit()).count();
        let text = &bytes[end..end + digits];
        let octet = text.iter().fold(0, |octet, byte| octet * 10 + u32::from(byte - b'0'));
        if digits == 0 || digits > 3 || digits > 1 && text[0] == b'0' || octet > 255 {
            return None;
        }
        first = if index == 0 { octet } else { first };
        end += digits;
    }
    (!matches!(first, 0 | 127 | 224..) && alone(bytes, at, end - at, Some(b'.'))).then_some(end - at)
}

/// The length of a `kind` (UUID or IPv4 address) at `at`.
fn pattern(bytes: &[u8], at: usize, kind: Hit) -> Option<usize> {
    match kind {
        Hit::Uuid => uuid(bytes, at),
        Hit::Ipv4 => ipv4(bytes, at),
        _ => None,
    }
}


fn space(value: &[u8]) -> u128 {
    value.iter().filter_map(|byte| KINDS.iter().find(|kind| kind.contains(byte))).fold(1u128, |space, kind| space.saturating_mul(kind.len() as u128))
}

/// Each needle's replacement (its value, else a mask), the same for `replace` and `grep` from the same needles file, and
/// every needle and replacement (taken: a later replacement never equals one).
pub(crate) fn replacements(list: &[(Vec<u8>, Option<Vec<u8>>)]) -> io::Result<(Vec<Vec<u8>>, HashSet<Vec<u8>>)> {
    // A replacement is never a needle or another replacement; a needle given itself as its value is kept (a version
    // --ips would take for an address).
    let mut taken: HashSet<Vec<u8>> = list.iter().map(|(needle, _)| needle.clone()).collect();
    for (index, (needle, value)) in list.iter().enumerate().filter_map(|(index, (needle, value))| Some((index, (needle, value.as_ref()?)))) {
        if value != needle && !taken.insert(value.clone()) {
            return Err(io::Error::other(format!("needle {}: its value is a needle or another value", index + 1)));
        }
    }
    // Replacements come from a stream seeded by their place (a needle's among the needles, then pattern values in the
    // order met), never from the value: a replacement shows only the value's length and kinds, and a guess cannot be
    // checked against it. A needle with fewer possible replacements than there are needles could never get one.
    let mut replacements = Vec::new();
    for (index, (needle, value)) in list.iter().enumerate() {
        if value.is_none() && space(needle) <= 2 * list.len() as u128 {
            return Err(io::Error::other(format!("needle {} is too short for a distinct replacement: choose a longer one", index + 1)));
        }
        // A needle that is a UUID or IPv4 address is replaced by one (an address stays an address).
        let kind = [Hit::Uuid, Hit::Ipv4].into_iter().find(|&kind| pattern(needle, 0, kind) == Some(needle.len())).unwrap_or(Hit::Needle);
        let replacement = value.clone().unwrap_or_else(|| draw(needle, kind, index as u64, &taken));
        taken.insert(replacement.clone());
        replacements.push(replacement);
    }
    Ok((replacements, taken))
}

/// Each needle holding a `/` as JSON writes it escaped (`\\/`: Foundation's JSONEncoder, in the files the app's launchers
/// write and the app reads back), with its replacement escaped the same way: a path in such a file gets the replacement
/// it gets everywhere else, never one made of its components' (the app compares the two in replay). A needle whose value
/// has its `/` elsewhere gets none: the plain check (test/scrub.py) finds that escaped form if a capture holds it.
fn escaped(needles: &[Vec<u8>], replacements: &[Vec<u8>]) -> Vec<(Vec<u8>, Vec<u8>)> {
    let escape = |bytes: &[u8]| bytes.iter().flat_map(|&byte| if byte == b'/' { vec![b'\\', b'/'] } else { vec![byte] }).collect::<Vec<u8>>();
    needles.iter().zip(replacements).filter(|(needle, _)| needle.contains(&b'/')).filter_map(|(needle, replacement)| {
        let (needle, replacement) = (escape(needle), escape(replacement));
        (needle.len() == replacement.len() && !needles.contains(&needle)).then_some((needle, replacement))
    }).collect()
}


/// One reviewed substitution per position, longest match first; replacement bytes are never searched again.
pub(crate) fn replace(bytes: &mut [u8],pairs: &[(Vec<u8>,Vec<u8>)])->io::Result<usize> {
    if pairs.iter().any(|(a,b)|a.is_empty() || a.len()!=b.len()) {return Err(io::Error::other("needles and replacements must have equal, nonzero byte lengths"))}
    let mut first=vec![Vec::new();256];
    for (index,(needle,_)) in pairs.iter().enumerate() {first[needle[0] as usize].push(index);}
    for list in &mut first {list.sort_by_key(|&index|std::cmp::Reverse(pairs[index].0.len()));}
    let (mut at,mut count)=(0,0);
    for _ in 0..bytes.len() {
        if at==bytes.len() {break}
        if let Some(&index)=first[bytes[at] as usize].iter().find(|&&index|bytes[at..].starts_with(&pairs[index].0)) {
            let (needle,replacement)=&pairs[index];bytes[at..at+needle.len()].copy_from_slice(replacement);at+=needle.len();count+=1;
        } else {at+=1;}
    }
    Ok(count)
}

/// Collect actual textual IPv4 values from current record bytes. Explicit policy entries win.
pub(crate) fn ips(bytes: &[u8], list: &mut Vec<(Vec<u8>,Option<Vec<u8>>)>) {
    for at in 0..bytes.len() {
        if let Some(length)=ipv4(bytes,at) {
            let value=&bytes[at..at+length];
            if !list.iter().any(|(needle,_)|needle==value) {list.push((value.to_vec(),None));}
        }
    }
}

pub(crate) fn pairs(list: &[(Vec<u8>,Option<Vec<u8>>)]) -> io::Result<Vec<(Vec<u8>,Vec<u8>)>> {
    let needles:Vec<_>=list.iter().map(|(needle,_)|needle.clone()).collect();
    if needles.iter().any(Vec::is_empty) || needles.iter().collect::<HashSet<_>>().len()!=needles.len() {return Err(io::Error::other("an empty or repeated needle"))}
    if list.iter().any(|(needle,value)|value.as_ref().is_some_and(|v|v.len()!=needle.len())) {return Err(io::Error::other("a value needs its needle's byte length"))}
    let values=replacements(list)?.0;
    Ok(needles.iter().cloned().zip(values.iter().cloned()).chain(escaped(&needles,&values)).collect())
}
}
