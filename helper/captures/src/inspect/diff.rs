//! Bounded Myers alignment and grouping ported from app-caps-base (6e6ce06)
//! helper/bin/src/capture/diff.rs, over the current generated record definitions.
use super::*;
use std::{collections::HashMap,fs::File,hash::{DefaultHasher,Hash,Hasher},ops::Range,path::{Path,PathBuf}};
#[derive(Debug, PartialEq)]
enum Node {
    /// Printed as it is: null, a bool, a number, `<json>`, a frame's kind and id, its method, a note.
    Word(String),
    /// A string, printed quoted.
    Text(String),
    /// Bytes nothing here knows the structure of: printed as text when UTF-8, otherwise as hex.
    Bytes(Vec<u8>),
    List(Vec<Node>),
    Fields(Vec<(String, Node)>),
    /// Bytes that are whole frames of our protocol.
    Frames(Vec<Node>),
    /// One frame: its parts one after another (kind and id, method, value, ...).
    Frame(Vec<Node>),
}

impl std::fmt::Display for Node {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let joined = |out: &mut std::fmt::Formatter<'_>, items: &[Node], gap: &str| {
            items.iter().enumerate().try_for_each(|(index, item)| write!(out, "{}{item}", if index > 0 { gap } else { "" }))
        };
        match self {
            Node::Word(word) => out.write_str(word),
            Node::Text(text) => write!(out, "{text:?}"),
            Node::Bytes(bytes) => match std::str::from_utf8(bytes) {
                Ok(text) => write!(out, "b{text:?}"),
                Err(_) => {
                    out.write_str("hex(")?;
                    bytes.iter().try_for_each(|byte| write!(out, "{byte:02x}"))?;
                    out.write_str(")")
                }
            },
            Node::List(items) => {
                out.write_str("[")?;
                joined(out, items, ", ")?;
                out.write_str("]")
            }
            Node::Fields(fields) => {
                out.write_str("{")?;
                for (index, (key, item)) in fields.iter().enumerate() {
                    write!(out, "{}{key}: {item}", if index > 0 { ", " } else { "" })?;
                }
                out.write_str("}")
            }
            Node::Frames(frames) => {
                out.write_str("frames[")?;
                joined(out, frames, ", ")?;
                out.write_str("]")
            }
            Node::Frame(parts) => joined(out, parts, " "),
        }
    }
}

/// The most edits an alignment searches: Myers keeps a row per edit, so its memory and time grow with their square.
/// Beyond it the rest is one change from where the two start to differ.
const EDITS: usize = 1024;

/// How much of a value a change shows: past it the value is cut and its length named (groups stay readable).
const SHOWN: usize = 1000;

/// How much unchanged text a long change shows on each side of where its two sides differ.
const CONTEXT: usize = 40;

/// What changed: the old and the new (None: only on the other side).
type Change = (Option<String>, Option<String>);

/// The same change wherever it is: how often, in how many pairs of captures, and the first place.
#[derive(Debug, PartialEq)]
pub(super) struct Group {
    pub change: Change,
    pub count: usize,
    pub pairs: usize,
    pub first: String,
}

/// Two captures or directories compared: how many pairs of captures, the changes grouped (most frequent first) and the
/// captures that had no counterpart.
#[derive(Debug, PartialEq)]
pub(super) struct Compared {
    pub pairs: usize,
    pub groups: Vec<Group>,
    pub unpaired: Vec<PathBuf>,
}

#[derive(Clone, Copy)]
enum Step {
    Same(usize, usize),
    Removed(usize),
    Added(usize),
}

/// How many items `a` and `b` have in common at their start, and then at their end.
fn ends<K: PartialEq>(a: &[K], b: &[K]) -> (usize, usize) {
    let start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    (start, a[start..].iter().rev().zip(b[start..].iter().rev()).take_while(|(x, y)| x == y).count())
}

/// The shortest edit script from `a` to `b` (Myers, after their common start and end); None past EDITS edits.
fn script<K: PartialEq>(a: &[K], b: &[K]) -> Option<Vec<Step>> {
    let (start, end) = ends(a, b);
    let (x, y) = (&a[start..a.len() - end], &b[start..b.len() - end]);
    let (n, m) = (x.len() as isize, y.len() as isize);
    let limit = ((n + m) as usize).min(EDITS) as isize;
    // v[k]: how far along `x` the furthest path on diagonal k (i - j) got; one row kept per edit for the way back.
    let at = |k: isize| (k + limit + 1) as usize;
    let (mut v, mut rows) = (vec![0isize; 2 * limit as usize + 3], Vec::new());
    let mut found = None;
    'search: for d in 0..=limit {
        rows.push(v.clone());
        for k in (-d..=d).step_by(2) {
            let mut i = if k == -d || (k != d && v[at(k - 1)] < v[at(k + 1)]) { v[at(k + 1)] } else { v[at(k - 1)] + 1 };
            let mut j = i - k;
            while i < n && j < m && x[i as usize] == y[j as usize] {
                (i, j) = (i + 1, j + 1);
            }
            v[at(k)] = i;
            if i >= n && j >= m {
                found = Some(d);
                break 'search;
            }
        }
    }
    let (mut i, mut j, mut steps) = (n, m, Vec::new());
    for d in (1..=found?).rev() {
        let (v, k) = (&rows[d as usize], i - j);
        let down = k == -d || (k != d && v[at(k - 1)] < v[at(k + 1)]);
        // From the furthest point of the diagonal before, one edit (down: an item of b, right: one of a), then same
        // items to (i, j).
        let (from_i, from_j) = if down { (v[at(k + 1)], v[at(k + 1)] - k - 1) } else { (v[at(k - 1)], v[at(k - 1)] - k + 1) };
        while i > from_i + isize::from(!down) {
            (i, j) = (i - 1, j - 1);
            steps.push(Step::Same(start + i as usize, start + j as usize));
        }
        steps.push(if down { Step::Added(start + from_j as usize) } else { Step::Removed(start + from_i as usize) });
        (i, j) = (from_i, from_j);
    }
    steps.extend((0..i as usize).rev().map(|back| Step::Same(start + back, start + back - i as usize + j as usize)));
    steps.extend((0..start).rev().map(|same| Step::Same(same, same)));
    steps.reverse();
    steps.extend((0..end).map(|same| Step::Same(a.len() - end + same, b.len() - end + same)));
    Some(steps)
}

/// The script, or past EDITS one run: everything between the common start and end removed and added.
fn aligned<K: PartialEq>(a: &[K], b: &[K]) -> Vec<Step> {
    script(a, b).unwrap_or_else(|| {
        let (start, end) = ends(a, b);
        (0..start).map(|same| Step::Same(same, same))
            .chain((start..a.len() - end).map(Step::Removed))
            .chain((start..b.len() - end).map(Step::Added))
            .chain((0..end).map(|same| Step::Same(a.len() - end + same, b.len() - end + same)))
            .collect()
    })
}

/// Words of a text or bytes value: runs of ASCII letters and digits; one word each: a CSI escape sequence (ESC [, its
/// parameters and final byte: no text inside), ESC and the byte after it (an OSC's text, a title or a URL, is words), a
/// UTF-8 character beyond ASCII (whole when the bytes after its lead byte continue it), any other byte. An escape's
/// final letter or a box line beside a word would otherwise make one change another one at every place.
fn words(bytes: &[u8]) -> Vec<Range<usize>> {
    let (mut out, mut at) = (Vec::new(), 0);
    while at < bytes.len() {
        let rest = &bytes[at..];
        let length = match rest[0] {
            byte if byte.is_ascii_alphanumeric() => rest.iter().take_while(|byte| byte.is_ascii_alphanumeric()).count(),
            0x1b if rest.get(1) == Some(&b'[') => rest[2..].iter().position(|byte| (0x40..=0x7e).contains(byte)).map_or(rest.len(), |end| end + 3),
            0x1b => rest.len().min(2),
            byte => {
                let width = (byte.leading_ones() as usize).clamp(1, 4);
                let whole = width > 1 && rest.len() >= width && rest[1..width].iter().all(|byte| byte & 0xc0 == 0x80);
                if whole { width } else { 1 }
            }
        };
        out.push(at..at + length);
        at += length;
    }
    out
}

/// Where two values' words differ, in bytes: each run of edits is one change, joined across one unchanged byte that is
/// no word (`100.23` -> `7.4` is one change).
fn hunks(a: &[u8], b: &[u8]) -> Vec<(Range<usize>, Range<usize>)> {
    let (x, y) = (words(a), words(b));
    let (xs, ys): (Vec<&[u8]>, Vec<&[u8]>) = (x.iter().map(|word| &a[word.clone()]).collect(), y.iter().map(|word| &b[word.clone()]).collect());
    let joins = |word: &[u8]| word.len() == 1 && !word[0].is_ascii_alphanumeric() && word[0] < 0x80;
    // Runs in words: [old start, old end, new start, new end].
    let (mut runs, mut since, mut last): (Vec<[usize; 4]>, usize, &[u8]) = (Vec::new(), usize::MAX, &[]);
    let (mut i, mut j) = (0, 0);
    for step in aligned(&xs, &ys) {
        if let Step::Same(..) = step {
            (last, i, j, since) = (xs[i], i + 1, j + 1, since.saturating_add(1));
            continue;
        }
        if runs.is_empty() || !(since == 0 || since == 1 && joins(last)) {
            runs.push([i, i, j, j]);
        }
        (i, j) = match step { Step::Removed(_) => (i + 1, j), _ => (i, j + 1) };
        let run = runs.last_mut().unwrap();
        (run[1], run[3], since) = (i, j, 0);
    }
    let bytes = |words: &[Range<usize>], all: usize, start: usize, end: usize| match start < end {
        true => words[start].start..words[end - 1].end,
        false => words.get(start).map_or(all, |word| word.start)..words.get(start).map_or(all, |word| word.start),
    };
    runs.into_iter().map(|[i0, i1, j0, j1]| (bytes(&x, a.len(), i0, i1), bytes(&y, b.len(), j0, j1))).collect()
}

/// Text cut at SHOWN bytes (on a character); `length` past SHOWN is named after it.
fn cut(text: &str, length: usize) -> String {
    let mut end = text.len().min(SHOWN);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    if length > SHOWN { format!("{} ... ({length} bytes)", &text[..end]) } else { text[..end].into() }
}

/// Part of a value as inspect shows text: quoted when UTF-8, otherwise as hex; cut at SHOWN bytes.
fn quoted(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => format!("{:?}", cut(text, 0)),
        Err(_) => format!("hex({})", bytes[..bytes.len().min(SHOWN)].iter().map(|byte| format!("{byte:02x}")).collect::<String>()),
    }
}

/// A change of a value for reading. Longer than SHOWN (one long word, a base64 blob), both sides are shown around where
/// they differ (CONTEXT unchanged bytes each side, `... ` when cut before) and their length named: from its start the
/// difference could lie past the cut, and different changes would look the same.
fn shown(old: &[u8], new: &[u8]) -> Change {
    if old.len().max(new.len()) <= SHOWN {
        return (Some(quoted(old)), Some(quoted(new)));
    }
    let (start, end) = ends(old, new);
    let side = |bytes: &[u8]| {
        let (mut from, mut to) = (start.saturating_sub(CONTEXT), bytes.len() - end.saturating_sub(CONTEXT));
        if let Ok(text) = std::str::from_utf8(bytes) {
            while !text.is_char_boundary(from) {
                from -= 1;
            }
            while !text.is_char_boundary(to) {
                to += 1;
            }
        }
        Some(format!("{}{} ... ({} bytes)", if from > 0 { "... " } else { "" }, quoted(&bytes[from..to]), bytes.len()))
    };
    (side(old), side(new))
}

/// A whole node or record line as a change shows it: as inspect prints it, cut past SHOWN bytes.
fn whole(text: String) -> String {
    cut(&text, text.len())
}

/// What aligns two items: the variant, a frame's first word without digits (its kind) and its method, a value's field
/// names.
fn shape(node: &Node) -> u64 {
    let mut hash = DefaultHasher::new();
    std::mem::discriminant(node).hash(&mut hash);
    match node {
        Node::Fields(fields) => fields.iter().for_each(|(name, _)| name.hash(&mut hash)),
        Node::Frame(parts) => parts.iter().take(2).for_each(|part| {
            if let Node::Word(word) = part {
                word.chars().filter(|letter| !letter.is_ascii_digit()).collect::<String>().hash(&mut hash);
            }
        }),
        _ => {}
    }
    hash.finish()
}

/// Two item lists aligned on their shapes; each item's place is `path[index]` (the index on its own side).
fn listed(a: &[Node], b: &[Node], path: &str, out: &mut Vec<(Change, String)>) {
    let (x, y): (Vec<u64>, Vec<u64>) = (a.iter().map(shape).collect(), b.iter().map(shape).collect());
    for step in aligned(&x, &y) {
        match step {
            Step::Same(i, j) => nodes(&a[i], &b[j], &format!("{path}[{i}]"), out),
            Step::Removed(i) => out.push(((Some(whole(a[i].to_string())), None), format!("{path}[{i}]"))),
            Step::Added(j) => out.push(((None, Some(whole(b[j].to_string()))), format!("{path}[{j}]"))),
        }
    }
}

/// Where `a` and `b` differ at `path`: per run of differing words in a value, per field or item only on one side; a
/// node that became another kind (bytes that no longer decode as frames) shown whole on both sides.
fn nodes(a: &Node, b: &Node, path: &str, out: &mut Vec<(Change, String)>) {
    if a == b {
        return;
    }
    match (a, b) {
        (Node::List(x), Node::List(y)) | (Node::Frames(x), Node::Frames(y)) => listed(x, y, path, out),
        (Node::Frame(x), Node::Frame(y)) => {
            // A part's place: the frame's words before it ("request 1 files.read").
            let (p, q): (Vec<u64>, Vec<u64>) = (x.iter().map(shape).collect(), y.iter().map(shape).collect());
            for step in aligned(&p, &q) {
                let place = |index: usize, parts: &[Node]| {
                    let before: Vec<String> = parts[..index].iter().filter(|part| matches!(part, Node::Word(_))).map(Node::to_string).collect();
                    if before.is_empty() { path.to_string() } else { format!("{path} {}", before.join(" ")) }
                };
                match step {
                    Step::Same(i, j) => nodes(&x[i], &y[j], &place(i, x), out),
                    Step::Removed(i) => out.push(((Some(whole(x[i].to_string())), None), place(i, x))),
                    Step::Added(j) => out.push(((None, Some(whole(y[j].to_string()))), place(j, y))),
                }
            }
        }
        (Node::Fields(x), Node::Fields(y)) => {
            for (name, value) in x {
                match y.iter().find(|(other, _)| other == name) {
                    Some((_, other)) => nodes(value, other, &format!("{path}.{name}"), out),
                    None => out.push(((Some(whole(format!("{name}: {value}"))), None), path.into())),
                }
            }
            for (name, value) in y.iter().filter(|(name, _)| !x.iter().any(|(other, _)| other == name)) {
                out.push(((None, Some(whole(format!("{name}: {value}")))), path.into()));
            }
        }
        (Node::Word(x), Node::Word(y)) | (Node::Text(x), Node::Text(y)) => leaf(x.as_bytes(), y.as_bytes(), path, out),
        (Node::Bytes(x), Node::Bytes(y)) => leaf(x, y, path, out),
        _ => out.push(((Some(whole(a.to_string())), Some(whole(b.to_string()))), path.into())),
    }
}

fn leaf(a: &[u8], b: &[u8], path: &str, out: &mut Vec<(Change, String)>) {
    out.extend(hunks(a, b).into_iter().map(|(old, new)| (shown(&a[old], &b[new]), path.to_string())));
}


impl From<messages::wire::Value> for Node {
    fn from(value:messages::wire::Value)->Self {
        use messages::wire::Value;
        match value {
            Value::Null=>Node::Word("null".into()),Value::Bool(v)=>Node::Word(v.to_string()),
            Value::Unsigned(v)=>Node::Word(v.to_string()),Value::Negative(v)=>Node::Word(v.to_string()),
            Value::Float(v)=>Node::Word(if v.is_nan(){format!("NaN({:016x})",v.to_bits())}else{v.to_string()}),
            Value::String(v)=>Node::Text(v),Value::Bytes(v)=>Node::Bytes(v),
            Value::List(v)=>Node::List(v.into_iter().map(Node::from).collect()),
            Value::Map(v)=>Node::Fields(v.into_iter().map(|(name,v)|(name,Node::from(v))).collect()),
        }
    }
}

/// Build the same field tree the generated reader walks; no Debug parser or second wire grammar.
fn value(form: Form, bytes: &[u8]) -> io::Result<Node> {
    use messages::{schema::{Atom,Shape,Visit},wire::{Element,Fixed}};
    let mut stack: Vec<(String,Node)> = Vec::new();
    let mut result=None;
    SCHEMA.visit(form,bytes,&mut |event| match event {
        Visit::Enter{name,scalar,form,bytes,fixed,..} => {
            let mut c=Cursor::new(bytes);
            let node=match form {
                Form::Named(n) => match &SCHEMA.types[n] {
                    Shape::Message(_) | Shape::Struct(_) => Node::Fields(Vec::new()),
                    Shape::Union(_) => Node::Fields(vec![("variant".into(),Node::Word(c.varint().and_then(|tag|SCHEMA.labels[n].iter().find(|v|v.0==tag)).map_or_else(||"unknown".into(),|v|v.1.into())))]),
                    shape => {
                        let tag=match shape {Shape::Enum(1,_)=>c.byte().map(u64::from),Shape::Enum(2,_) if fixed=><u16 as Fixed>::take(&mut c).map(u64::from),_=>c.varint()};
                        Node::Word(SCHEMA.labels[n].iter().find(|v|Some(v.0)==tag).map_or_else(||format!("{bytes:?}"),|v|v.1.into()))
                    },
                },
                Form::List(_) => Node::List(Vec::new()),
                Form::Optional(_) => Node::Fields(vec![("present".into(),Node::Word((bytes.first()==Some(&1)).to_string()))]),
                Form::Atom(Atom::Bytes,_) => {
                    let data=c.bytes().unwrap_or(bytes);
                    if scalar=="string" {Node::Text(String::from_utf8_lossy(data).into())}else{Node::Bytes(data.to_vec())}
                },
                Form::Atom(Atom::Value,_) => Node::from(messages::wire::Value::element(&mut c).expect("validated value")),
                Form::Atom(_,_) => {
                    macro_rules! number {($ty:ty)=>{(if fixed {<$ty as Fixed>::take(&mut c)}else{<$ty as Element>::element(&mut c)}).map(|v|v.to_string())}}
                    let text=match scalar {"u8"=>number!(u8),"u16"=>number!(u16),"u32"|"object"=>number!(u32),"u64"=>number!(u64),"i32"=>number!(i32),"i64"=>number!(i64),"f64"=>(if fixed {<f64 as Fixed>::take(&mut c)}else{<f64 as Element>::element(&mut c)}).map(|v|if v.is_nan(){format!("NaN({:016x})",v.to_bits())}else{v.to_string()}),"bool"=>number!(bool),_=>None};
                    text.map(Node::Word).unwrap_or_else(||Node::Bytes(bytes.to_vec()))
                },
            };
            stack.push((name.into(),node));
        },
        Visit::Leave => {
            let (name,node)=stack.pop().unwrap();
            match stack.last_mut() {
                Some((_,Node::Fields(fields))) => fields.push((name,node)),
                Some((_,Node::List(items))) => items.push(node),
                Some(_) => unreachable!("scalar has children"),
                None => result=Some(node),
            }
        }
    }).ok_or_else(||io::Error::other("diff: value does not match generated schema"))?;
    result.ok_or_else(||io::Error::other("diff: missing value"))
}

fn payload(shape: crate::records::Shape, bytes: &[u8], stream:&str,calls:&mut Calls) -> io::Result<Node> {
    use crate::records::Shape;
    if bytes.is_empty() {return Ok(Node::Word("()".into()))}
    if let Some(form)=shape.form() {return value(form,bytes)}
    if matches!(shape,Shape::Frames) {
        return Ok(Node::Frames(crate::records::frames(bytes).ok_or_else(||io::Error::other("invalid frames"))?.into_iter().map(|bytes|packet(stream,"in",bytes,calls)).collect::<io::Result<_>>()?))
    }
    Ok(match shape {Shape::Text=>Node::Text(String::from_utf8_lossy(bytes).into()),_=>Node::Bytes(bytes.to_vec())})
}

fn packet(stream:&str,direction:&str,bytes:&[u8],calls:&mut Calls) -> io::Result<Node> {
    let text=frame(stream,direction,bytes,calls,true).ok_or_else(||io::Error::other("invalid protocol frame"))?;
    let mut c=Cursor::new(bytes);let size=c.varint().unwrap() as usize;
    let envelope=Envelope::decode(c.take(size).unwrap()).unwrap();
    let (kind,id,body)=match envelope {
        Envelope::Call(call)=>(format!("call {} route={} id={}",name((call.part,call.command)),call.route,call.call),SCHEMA.command((call.part,call.command)).map(|c|c.2),Some(call.params)),
        Envelope::Notify(n)=>(format!("notify {} route={}",notify((n.part,n.notify)).unwrap_or("unknown"),n.route),SCHEMA.notify((n.part,n.notify)),Some(n.data)),
        Envelope::Result(reply)=> {
            let id=calls.methods.get(&(stream.to_owned(),direction!="in",reply.route,reply.call)).copied();
            match reply.outcome {Outcome::Ok(bytes)=>(format!("result {} route={} id={}",id.map(name).unwrap_or_else(||"unknown".into()),reply.route,reply.call),id.and_then(|id|SCHEMA.command(id)).and_then(|c|c.3),Some(bytes)),_=>return Ok(Node::Word(text))}
        },
        _=>return Ok(Node::Word(text)),
    };
    Ok(Node::Frame(vec![Node::Word(kind),match (id,body) {(Some(form),Some(bytes))=>value(form,&bytes)?,(_,Some(bytes)) if bytes.is_empty()=>Node::Word("()".into()),_=>return Err(io::Error::other("diff: unknown frame payload"))}]))
}

struct Side {reader:Reader<File>, kinds:BTreeMap<String,Kind>,calls:Calls}
impl Side {
    fn open(path:&Path)->io::Result<Self> {Ok(Self{reader:Reader::new(File::open(path)?,crate::LIMIT)?,kinds:BTreeMap::new(),calls:Calls::new()})}
    fn next(&mut self)->io::Result<(String,Node)> {
        let row=self.reader.next()?.ok_or_else(||io::Error::other("capture ended before outline"))?;
        let stream=&row.stream;
        let (op,node)=match row.event {
            Event::Open(open)=>{if !matches!(open.kind,Kind::FRAMES|Kind::BYTES|Kind::DATAGRAMS|Kind::RECORDS){return Err(io::Error::other("diff: unsupported capture kind"))}self.kinds.insert(stream.clone(),open.kind);("open".into(),Node::Fields(vec![("kind".into(),Node::Word(open.kind.0.to_string())),("name".into(),Node::Bytes(open.name)),("pid".into(),Node::Word(format!("{:?}",open.pid)))]))},
            Event::Close=>{self.kinds.remove(stream);("close".into(),Node::Word("()".into()))},
            Event::Record(op,args,answer)=> {
                crate::records::validate(stream,&op,&args,&answer,row.error.is_some())?;
                let mut fields=vec![("args".into(),payload(crate::records::shape(stream,&op,false),&args,stream,&mut self.calls)?),("output".into(),payload(if row.error.is_some(){crate::records::Shape::Value}else{crate::records::shape(stream,&op,true)},&answer,stream,&mut self.calls)?)];
                if let Some(process)=crate::records::inherited(&op,&args)? {
                    fields.push(("inherit.process".into(),value(SCHEMA.form("ssh_process").unwrap(),&process)?));
                }
                (op,Node::Fields(fields))
            },
            event=> {
                let (op,bytes,peer)=match event {Event::Read(bytes,peer)=>("read",bytes,peer),Event::Write(bytes,peer)=>("write",bytes,peer),_=>unreachable!()};
                let node=if self.kinds.get(stream)==Some(&Kind::FRAMES){packet(stream,if op=="read"{"in"}else{"out"},&bytes,&mut self.calls)?}else{Node::Bytes(bytes)};
                (op.into(),Node::Fields(vec![("data".into(),node),("peer".into(),Node::Word(format!("{peer:?}")))]))
            }
        };
        if !self.reader.extra().is_empty(){return Err(io::Error::other("diff: unknown capture fields"))}
        Ok((format!("{stream} {op}"),Node::Fields(vec![("value".into(),node),("error".into(),Node::Word(format!("{:?}",row.error))),("masked".into(),Node::Word(self.reader.masked().to_string()))])))
    }
}

struct Outline {layer:trace::Layer,keys:Vec<u64>,contents:Vec<u64>,sequences:Vec<u64>}
fn hash(value:impl Hash)->u64 {let mut h=DefaultHasher::new();value.hash(&mut h);h.finish()}
fn outline(path:&Path)->io::Result<Outline> {
    let (mut reader,header)=trace::Reader::new(File::open(path)?,crate::LIMIT)?;
    if header.wire!=0 {return Err(io::Error::other("diff: not a current protocol capture"))}
    let (mut keys,mut contents,mut sequences)=(Vec::new(),Vec::new(),Vec::new());
    for _ in 0.. {
        let Some(row)=reader.next()? else {break};
        let mut args=Cursor::new(&row.args);
        let op=if row.op=="record" {args.text().ok_or_else(||io::Error::other("diff: invalid native operation"))?}else{&row.op};
        keys.push(hash((row.section.chars().filter(|c|!c.is_ascii_digit()).collect::<String>(),op)));
        contents.push(hash((&row.section,&row.op,&row.args,row.sequence,&row.output,row.error)));
        sequences.push(row.sequence);
    }
    Ok(Outline{layer:header.layer,keys,contents,sequences})
}

fn two(a:&Path,b:&Path,x:&Outline,y:&Outline)->io::Result<Vec<(Change,String)>> {
    if x.layer!=y.layer {return Err(io::Error::other("capture layers differ"))}
    let (mut left,mut right,mut out)=(Side::open(a)?,Side::open(b)?,Vec::new());
    for step in aligned(&x.keys,&y.keys) {
        match step {
            Step::Same(i,j)=>{let ((key,old),(other,new))=(left.next()?,right.next()?);let here=format!("{}:{i} {}:{j} {key}",a.display(),b.display());nodes(&Node::Word(key),&Node::Word(other),&format!("{here} section"),&mut out);nodes(&Node::Word(x.sequences[i].to_string()),&Node::Word(y.sequences[j].to_string()),&format!("{here} sequence"),&mut out);nodes(&old,&new,&here,&mut out);},
            Step::Removed(i)=>{let (key,node)=left.next()?;out.push(((Some(whole(format!("{key} {node}"))),None),format!("{}:{i}",a.display())));},
            Step::Added(j)=>{let (key,node)=right.next()?;out.push(((None,Some(whole(format!("{key} {node}")))),format!("{}:{j}",b.display())));},
        }
    }
    Ok(out)
}
/// Two captures to compare, each with its outline.
type Pair = [(PathBuf, Outline); 2];

/// How many items two lists have in common, as multisets.
fn common(x: &[u64], y: &[u64]) -> usize {
    let mut counts: HashMap<u64, usize> = HashMap::new();
    x.iter().for_each(|item| *counts.entry(*item).or_default() += 1);
    y.iter().filter(|item| counts.get_mut(*item).is_some_and(|count| count.checked_sub(1).map(|left| *count = left).is_some())).count()
}

/// Captures of two directories paired per test (the directory they are in; names are random after a scrub): of the same
/// layer, the most equal records first, then the most (section, op) in common; none in common: unpaired.
fn paired(a: &Path, b: &Path, _jobs: usize) -> io::Result<(Vec<Pair>, Vec<PathBuf>)> {
    let mut tests: HashMap<PathBuf, [Vec<(PathBuf, Outline)>; 2]> = HashMap::new();
    for (side, root) in [a, b].into_iter().enumerate() {
        let files = super::tools::files(root)?;
        for (file, outlined) in files.iter().zip(files.iter().map(|file| outline(file))) {
            let test = file.parent().unwrap_or(root).strip_prefix(root).unwrap_or(Path::new("")).to_path_buf();
            tests.entry(test).or_default()[side].push((file.clone(), outlined?));
        }
    }
    let (mut pairs, mut unpaired) = (Vec::new(), Vec::new());
    let mut names: Vec<_> = tests.into_iter().collect();
    names.sort_by(|x, y| x.0.cmp(&y.0));
    for (_, [mut left, mut right]) in names {
        left.sort_by(|x, y| x.0.cmp(&y.0));
        right.sort_by(|x, y| x.0.cmp(&y.0));
        let mut scores: Vec<((usize, usize), usize, usize)> = left.iter().enumerate().flat_map(|(i, (_, x))| right.iter().enumerate()
            .filter(move |(_, (_, y))| x.layer==y.layer)
            .map(move |(j, (_, y))| ((common(&x.contents, &y.contents), common(&x.keys, &y.keys)), i, j)))
            .filter(|((_, keys), ..)| *keys > 0).collect();
        scores.sort_by_key(|(score, i, j)| (std::cmp::Reverse(*score), *i, *j));
        let (mut taken, mut chosen) = ((vec![false; left.len()], vec![false; right.len()]), Vec::new());
        for (_, i, j) in scores {
            if !taken.0[i] && !taken.1[j] {
                (taken.0[i], taken.1[j]) = (true, true);
                chosen.push((i, j));
            }
        }
        let (mut lefts, mut rights): (Vec<Option<_>>, Vec<Option<_>>) = (left.into_iter().map(Some).collect(), right.into_iter().map(Some).collect());
        chosen.sort();
        for (i, j) in chosen {
            pairs.push([lefts[i].take().unwrap(), rights[j].take().unwrap()]);
        }
        unpaired.extend(lefts.into_iter().chain(rights).flatten().map(|(file, _)| file));
    }
    unpaired.sort();
    Ok((pairs, unpaired))
}

/// Two captures, or directories paired per test, compared one pair at a time to bound decoded memory.
pub(super) fn compare(a: &Path, b: &Path, _jobs: usize) -> io::Result<Compared> {
    let (pairs, unpaired) = if a.is_dir() && b.is_dir() {
        paired(a, b, 1)?
    } else {
        (vec![[(a.to_path_buf(), outline(a)?), (b.to_path_buf(), outline(b)?)]], Vec::new())
    };
    let mut groups: HashMap<Change, (usize, usize, String)> = HashMap::new();
    for changes in pairs.iter().map(|[x,y]|two(&x.0,&y.0,&x.1,&y.1)) {
        let mut seen = std::collections::HashSet::new();
        for (change, place) in changes? {
            let group = groups.entry(change.clone()).or_insert((0, 0, place));
            group.0 += 1;
            if seen.insert(change) {
                group.1 += 1;
            }
        }
    }
    let mut groups: Vec<Group> = groups.into_iter().map(|(change, (count, pairs, first))| Group { change, count, pairs, first }).collect();
    groups.sort_by(|x, y| (std::cmp::Reverse(x.count), &x.change).cmp(&(std::cmp::Reverse(y.count), &y.change)));
    Ok(Compared { pairs: pairs.len(), groups, unpaired })
}

/// The comparison for reading: a total line, then `limit` groups (`count in N pairs: old -> new`, `+ new` / `- old` for
/// one side, and the first place), then the captures without a counterpart.
pub(super) fn print(compared: &Compared, limit: usize, out: &mut dyn io::Write) -> io::Result<()> {
    let count: usize = compared.groups.iter().map(|group| group.count).sum();
    writeln!(out, "{} capture pairs, {count} changes in {} groups, {} captures unpaired", compared.pairs, compared.groups.len(), compared.unpaired.len())?;
    for group in compared.groups.iter().take(limit) {
        let change = match &group.change {
            (Some(old), Some(new)) => format!("{old} -> {new}"),
            (Some(old), None) => format!("- {old}"),
            (None, Some(new)) => format!("+ {new}"),
            (None, None) => String::new(),
        };
        writeln!(out, "{} in {} pairs: {change}\n    first: {}", group.count, group.pairs, group.first)?;
    }
    if compared.groups.len() > limit {
        writeln!(out, "... {} more groups: raise --limit", compared.groups.len() - limit)?;
    }
    for file in &compared.unpaired {
        writeln!(out, "unpaired: {}", file.display())?;
    }
    Ok(())
}


#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn captured_records_align_insertions_deletions_and_reordering() {
        let root=std::path::PathBuf::from(std::env::var_os("TMPDIR").expect("task TMPDIR")).join(format!("diff-{}",std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let (header,rows)=trace::read(crate::test_capture::surface().as_slice(),crate::LIMIT).unwrap();
        let write=|name:&str,rows:&[trace::Record]| {
            let path=root.join(name);std::fs::create_dir_all(path.parent().unwrap()).unwrap();let mut writer=trace::Writer::corpus(Vec::new(),&header).unwrap();
            for (index,row) in rows.iter().enumerate() {let mut row=row.clone();row.sequence=index as u64;writer.push(&row).unwrap()}
            std::fs::write(&path,writer.finish().unwrap()).unwrap();path
        };
        let a=write("original.rpl.zst",&rows);
        let mut inserted=rows.clone();inserted.insert(5,rows[5].clone());
        let mut deleted=rows.clone();deleted.remove(5);
        let mut reordered=rows.clone();reordered.swap(4,5);
        assert_eq!(compare(&a,&a,1).unwrap(),Compared{pairs:1,groups:Vec::new(),unpaired:Vec::new()});
        for (name,rows) in [("insert",inserted),("delete",deleted),("reorder",reordered)] {
            let b=write(&format!("{name}.rpl.zst"),&rows);
            let found=compare(&a,&b,1).unwrap();
            println!("{name}: {found:?}");
            assert_eq!((found.pairs,found.groups.len(),found.groups.iter().map(|g|(g.count,g.pairs)).collect::<Vec<_>>(),found.unpaired),
                (1,if name=="reorder"{2}else{3},vec![(1,1);if name=="reorder"{2}else{3}],Vec::new()));
        }
        let mut other=rows.clone();other.insert(5,rows[5].clone());
        write("left/T/a.rpl.zst",&rows);
        write("left/T/b.rpl.zst",&other);
        write("right/T/renamed-z.rpl.zst",&other);
        write("right/T/renamed-a.rpl.zst",&rows);
        assert_eq!(compare(&root.join("left"),&root.join("right"),1).unwrap(),Compared{pairs:2,groups:Vec::new(),unpaired:Vec::new()});
        std::fs::remove_dir_all(root).unwrap();
    }
}
