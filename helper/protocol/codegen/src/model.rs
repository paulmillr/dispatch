//! The protocol's definitions as one model, whatever language renders them (helper/protocol/messages/<version>.json):
//! each version read with its own rules, and the append-only rule between consecutive
//! versions. The backends (rust.rs, swift.rs) only render a version; they never decide anything about the wire.

use crate::json::Json;

/// Scalar types: integers (their type is their range; varints in messages, fixed width in structs), f64, bool,
/// string, bytes, `value` (a dynamic tree) and `ranges` (a set of positions within a universe: messages/README.md, Wire).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Scalar {
    U8,
    U16,
    U32,
    /// A link-local object reference, encoded exactly as u32; distinct so generated walks cannot miss it.
    Object,
    U64,
    I32,
    I64,
    F64,
    Bool,
    String,
    Bytes,
    Value,
    Ranges,
}

pub const SCALARS: [(&str, Scalar); 13] = [
    ("u8", Scalar::U8), ("u16", Scalar::U16), ("u32", Scalar::U32), ("u64", Scalar::U64), ("i32", Scalar::I32),
    ("i64", Scalar::I64), ("f64", Scalar::F64), ("bool", Scalar::Bool), ("string", Scalar::String),
    ("bytes", Scalar::Bytes), ("value", Scalar::Value), ("ranges", Scalar::Ranges),
    ("object", Scalar::Object),
];

impl Scalar {
    pub fn native(self) -> Self { if self == Self::Object { Self::U32 } else { self } }
    pub fn name(self) -> &'static str {
        SCALARS.iter().find(|(_, s)| *s == self).unwrap().0
    }

    /// Bytes in a struct; None: not fixed width.
    pub fn width(self) -> Option<usize> {
        Some(match self {
            Scalar::U8 | Scalar::Bool => 1,
            Scalar::U16 => 2,
            Scalar::U32 | Scalar::Object | Scalar::I32 => 4,
            Scalar::U64 | Scalar::I64 | Scalar::F64 => 8,
            _ => return None,
        })
    }

    /// The largest value of an unsigned integer, the bounds of a signed one.
    pub fn range(self) -> Option<(i128, i128)> {
        Some(match self {
            Scalar::U8 => (0, 0xff),
            Scalar::U16 => (0, 0xffff),
            Scalar::U32 | Scalar::Object => (0, 0xffff_ffff),
            Scalar::U64 => (0, u64::MAX.into()),
            Scalar::I32 => (i32::MIN.into(), i32::MAX.into()),
            Scalar::I64 => (i64::MIN.into(), i64::MAX.into()),
            _ => return None,
        })
    }
}

/// A field's type.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Scalar(Scalar),
    Named(String),
    Optional(Box<Kind>),
    List(Box<Kind>),
    Bounded(Box<Kind>, Bound),
}

/// A byte-leaf budget; prose does not change its accepted encodings.
#[derive(Clone, Debug)]
pub struct Bound { pub bytes:u64, pub because:String }
impl PartialEq for Bound { fn eq(&self,other:&Self)->bool { self.bytes==other.bytes } }
impl Eq for Bound {}
impl std::hash::Hash for Bound { fn hash<H:std::hash::Hasher>(&self,state:&mut H) { std::hash::Hash::hash(&self.bytes,state); } }

impl Kind {
    pub fn plain(&self)->&Kind { if let Self::Bounded(k,_) = self { k } else { self } }

    pub fn bound(&self)->Option<&Bound> {
        match self {
            Self::Bounded(_,b)=>Some(b),
            Self::Optional(k)|Self::List(k)=>k.bound(),
            _=>None,
        }
    }

    /// A string or byte leaf, optionally repeated or absent.
    pub fn bytes(&self)->bool {
        match self.plain() {
            Self::Scalar(Scalar::String|Scalar::Bytes)=>true,
            Self::Optional(k)|Self::List(k)=>k.bytes(),
            _=>false,
        }
    }
    /// A counted sequence of native frames; a bare frame is not a field kind.
    pub fn frames(&self) -> bool {
        matches!(self, Self::List(k) if matches!(&**k, Self::Named(n) if n == "frame"))
    }
    pub fn parse(text: &str) -> Option<Kind> {
        if let Some(inner) = text.strip_suffix('?') {
            return Some(Kind::Optional(Box::new(Kind::parse(inner)?)));
        }
        if let Some(inner) = text.strip_prefix('[').and_then(|k| k.strip_suffix(']')) {
            return Some(Kind::List(Box::new(Kind::parse(inner)?)));
        }
        if let Some((_, scalar)) = SCALARS.iter().find(|(n, _)| *n == text) {
            return Some(Kind::Scalar(*scalar));
        }
        word(text).then(|| Kind::Named(text.to_string()))
    }

    pub fn text(&self) -> String {
        match self {
            Kind::Bounded(k,_) => k.text(),
            Kind::Scalar(s) => s.name().into(),
            Kind::Named(n) => n.clone(),
            Kind::Optional(k) => format!("{}?", k.text()),
            Kind::List(k) => format!("[{}]", k.text()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub kind: Kind,
    /// A node id (the helper's Id): tools find ids by this mark.
    pub id: bool,
    /// Capture-only: mask each string/byte value with a marker, preserving shape but no secret lengths.
    pub secret: bool,
    /// Capture-only: a reading of the connection's clock (spec: time is relative to protocol start, never state):
    /// captures compare it by its presence only, never its value.
    pub clock: bool,
    /// An unsigned integer's low bits only (a value below 2^bits; a reader refuses more): what the receiver rebuilds
    /// from context (truncated sequence numbers).
    pub bits: Option<u8>,
    /// A `ranges` field's universe [0, N): a number, or an earlier unsigned integer field of the same message.
    pub universe: Option<Universe>,
    /// What a reader takes when an older writer did not have the field: declared for every field a version appends
    /// (unless optional: absent is none), with `because` saying why it behaves as before. None: the type's own
    /// (0, false, empty, an enum's 0, a union's first variant).
    pub default: Option<Literal>,
    pub because: String,
    /// A list at a message's end that is not written while it and the fields after it are empty: a value without it stays
    /// byte for byte what it was before the field was appended, and so does a hash over it.
    pub omitted: bool,
    pub doc: String,
}

/// A declared default: an integer (or f64), a bool, a string (or an enum's value by name), or empty (a list, a
/// message: every field its own default).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Literal {
    Int(i64),
    Bool(bool),
    Text(String),
    Empty,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Universe {
    Count(u64),
    Field(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Width {
    /// One byte on the wire.
    U8,
    /// A varint up to 65535 (two bytes in a struct).
    U16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variant {
    pub id: u16,
    pub name: String,
    /// What it holds (inline fields become the message `<union>_<variant>`); None: nothing.
    pub kind: Option<Kind>,
    /// How long (ms) an item of this kind lives, for a log's item kinds (1.6); not part of the wire: a later version
    /// may change it.
    pub limit: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    Message(Vec<Field>),
    Struct(Vec<Field>),
    Enum(Width, Vec<(u16, String)>),
    Flags(Vec<(u8, String)>),
    Union(Vec<Variant>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Type {
    pub name: String,
    pub doc: String,
    pub body: Body,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Class {
    pub name: String,
    pub first: u8,
    pub last: u8,
    pub header: Option<String>,
    /// The header field (u64) that says how many positions or bytes a frame holds: its body's first field (a list,
    /// or bytes) holds that many. A receiver takes frames of types it does not know by it (log and stream classes).
    pub count: Option<String>,
    pub doc: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    Fields(Vec<Field>),
    /// The body is this message's body.
    Type(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub id: u8,
    pub name: String,
    pub class: String,
    pub doc: String,
    pub content: Content,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Value {
    pub id: u16,
    pub name: String,
    pub kind: Kind,
    pub object: String,
    /// The value-class frame that carries it (its queue: a viewer's values are commands).
    pub frame: String,
    pub doc: String,
}

/// Frame type numbers [first, last] and their queue (0: none, the frame rides along).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Queue {
    pub queue: u8,
    pub first: u8,
    pub last: u8,
    pub doc: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    pub id: u16,
    pub name: String,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Method {
    pub id: u16,
    pub name: String,
    pub doc: String,
    pub params: String,
    pub result: Option<Kind>,
    pub outputs: Vec<Output>,
    pub slot: Option<Kind>,
    pub class: String,
    pub subject: Option<String>,
    /// Parameters identifying replaceable undelivered commands; absent is not replaceable, empty is method-wide.
    pub key: Option<Vec<String>>,
    /// Writes to a terminal (travels in the subject pane's input stream), stays open with outputs, is run again at the
    /// call's interval, usually carries a large params body, returns replaceable state keyed by all params.
    pub marks: [bool; MARKS.len()],
}

pub const MARKS: [&str; 5] = ["writes", "subscription", "poll", "body", "state"];

/// Names the backends give their own items beside the types (`Frame`, `Header`, `ValueData`, the `read` and `methods`
/// namespaces), and Swift's `Self`, `.Type` and `.Protocol`: no type or frame takes them.
pub const RESERVED: [&str; 10] = ["frame", "frames", "header", "value_data", "payload", "read", "methods", "self", "type", "protocol"];

/// Reply priority classes a method may name (sync's `conn::class`).
pub const PRIORITIES: [&str; 9] = ["control", "input", "event", "focused", "structure", "panes", "scrollback", "files", "background"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Codec {
    pub id: u8,
    pub name: String,
    pub doc: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Definitions {
    pub version: u32,
    pub doc: String,
    pub classes: Vec<Class>,
    pub queues: Vec<Queue>,
    pub frames: Vec<Frame>,
    /// In file order, each union's inline variant messages right after it.
    pub types: Vec<Type>,
    pub values: Vec<Value>,
    pub methods: Vec<Method>,
    pub codecs: Vec<Codec>,
}

impl Definitions {
    /// One aggregate staging capacity for every method; upload marks determine its size, not its scope.
    pub fn staging(&self)->Result<Option<(u64,u64)>,String> {
        fn prefix(n:u64)->u64 {
            if n<128 { return 1; }
            (1..=8).find(|&i|i==8 || n<(1u64<<(4+8*i))).unwrap()+1
        }
        fn size(d:&Definitions,k:&Kind,bound:Option<u64>,stack:&mut Vec<String>)->Option<u64> {
            match k {
                Kind::Bounded(k,b)=>size(d,k,Some(b.bytes),stack),
                Kind::Optional(k)=>size(d,k,bound,stack)?.checked_add(1),
                Kind::List(_)=>None,
                Kind::Scalar(s)=>Some(match s {
                    Scalar::U8=>2,Scalar::U16=>3,Scalar::U32|Scalar::Object|Scalar::I32=>5,Scalar::U64|Scalar::I64=>9,
                    Scalar::Bool=>1,Scalar::F64=>8,
                    Scalar::String|Scalar::Bytes=>{ let n=bound?; return n.checked_add(prefix(n)); },
                    _=>return None,
                }),
                Kind::Named(n)=>{
                    if stack.contains(n) { return None; }
                    stack.push(n.clone());
                    let result=match &d.get(n)?.body {
                        Body::Message(f)=>{
                            let n=f.iter().try_fold(0u64,|n,f|n.checked_add(size(d,&f.kind,None,stack)?))?;
                            n.checked_add(prefix(n))
                        },
                        Body::Struct(f)=>{
                            let n=f.iter().try_fold(0u64,|n,f|n.checked_add(match &f.kind {
                                Kind::Scalar(s)=>s.width()? as u64,
                                Kind::Named(n)=>match &d.get(n)?.body { Body::Enum(Width::U8,_)=>1,Body::Enum(Width::U16,_)=>2,_=>return None },
                                _=>return None,
                            }))?;
                            n.checked_add(prefix(n))
                        },
                        Body::Enum(Width::U8,_)=>Some(1),Body::Enum(Width::U16,_)=>Some(3),Body::Flags(_)=>Some(9),
                        Body::Union(_)=>None,
                    };
                    stack.pop();
                    result
                },
            }
        }
        let (mut body,mut envelope)=(0,0);
        let mut any=false;
        for m in self.methods.iter().filter(|m|m.marks[3]) {
            let error=||format!("{}: upload metadata has no finite encoded maximum",m.name);
            let Body::Message(fields)=&self.get(&m.params).ok_or_else(error)?.body else { return Err(error()); };
            let mut bytes=None;
            for f in fields.iter().filter(|f|f.kind.text().trim_end_matches('?')=="bytes") {
                bytes=Some(bytes.unwrap_or(0u64).max(f.kind.bound().ok_or_else(error)?.bytes));
            }
            let bytes=bytes.ok_or_else(error)?;
            let total=fields.iter().try_fold(0u64,|n,f|n.checked_add(size(self,&f.kind,None,&mut Vec::new())?)).ok_or_else(error)?;
            body=body.max(bytes);
            envelope=envelope.max(total.checked_sub(bytes).ok_or_else(error)?);
            any=true;
        }
        body.checked_add(envelope).ok_or("staging capacity exceeds u64")?;
        Ok(any.then_some((body,envelope)))
    }

    /// Named types reachable from channel headers, including nested records and recursive lists.
    pub fn headers(&self) -> std::collections::BTreeSet<&str> {
        let mut names:std::collections::BTreeSet<_>=self.classes.iter().filter_map(|c|c.header.as_deref()).collect();
        for _ in 0..=self.types.len() {
            let before=names.len();
            let nested:Vec<_>=self.types.iter().filter(|t|names.contains(t.name.as_str())).flat_map(|t|match &t.body {
                Body::Message(fields)|Body::Struct(fields)=>fields.iter().map(|f|&f.kind).collect::<Vec<_>>(),
                Body::Union(variants)=>variants.iter().filter_map(|v|v.kind.as_ref()).collect(),
                _=>Vec::new(),
            }).filter_map(|kind|std::iter::successors(Some(kind),|kind|match kind {
                Kind::List(inner)|Kind::Optional(inner)=>Some(inner.as_ref()),_=>None,
            }).find_map(|kind|match kind { Kind::Named(name)=>Some(name.as_str()),_=>None })).collect();
            names.extend(nested);
            if names.len()==before { return names }
        }
        unreachable!("header references reach a fixed point within the named type graph");
    }

    /// Effective key fields, in parameter order. State-shaped queries key every parameter.
    pub fn keys<'a>(&'a self, method: &Method) -> Option<Vec<&'a Field>> {
        let Body::Message(fields) = &self.get(&method.params).unwrap().body else { unreachable!("method params are a message") };
        if method.marks[4] { return Some(fields.iter().collect()) }
        method.key.as_ref().map(|names| names.iter().map(|name|fields.iter().find(|f|&f.name == name).expect("validated method key")).collect())
    }

    pub fn get(&self, name: &str) -> Option<&Type> {
        self.types.iter().find(|t| t.name == name)
    }

    pub fn class(&self, frame: &Frame) -> &Class {
        self.classes.iter().find(|c| c.name == frame.class).unwrap()
    }

    /// The fields a frame's body holds.
    pub fn fields<'a>(&'a self, frame: &'a Frame) -> &'a [Field] {
        match &frame.content {
            Content::Fields(fields) => fields,
            Content::Type(name) => match &self.get(name).unwrap().body {
                Body::Message(fields) => fields,
                _ => unreachable!(),
            },
        }
    }
}

/// A plain identifier: lowercase words joined by single underscores.
/// (No underscore before a digit: a name and its lowerCamel form turn into each other.)
pub fn word(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty() && b[0].is_ascii_lowercase() && !name.ends_with('_') && !name.contains("__")
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
        && !b.windows(2).any(|w| w[0] == b'_' && w[1].is_ascii_digit())
}

/// A name as a type: each word capitalized (`folder_summary` -> `FolderSummary`, `files.read` -> `FilesRead`).
pub fn camel(name: &str) -> String {
    name.split(['_', '.']).map(|w| {
        let mut c = w.chars();
        c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or_default()
    }).collect()
}

/// A name as a value (`faint_tail` -> `faintTail`).
pub fn lower(name: &str) -> String {
    let upper = camel(name);
    let mut c = upper.chars();
    c.next().map(|f| f.to_ascii_lowercase().to_string() + c.as_str()).unwrap_or_default()
}

pub(crate) fn text<'a>(item: &'a Json, key: &str, what: &str) -> Result<&'a str, String> {
    item.get(key).and_then(Json::text).ok_or(format!("{what}: no {key}"))
}

pub(crate) fn doc(item: &Json) -> String {
    item.get("doc").and_then(Json::text).unwrap_or_default().to_string()
}

pub(crate) fn number(item: &Json, key: &str, what: &str, max: i64) -> Result<i64, String> {
    item.get(key).and_then(Json::number).filter(|n| (0..=max).contains(n)).ok_or(format!("{what}: {key} must be 0..{max}"))
}

fn list<'a>(item: &'a Json, key: &str) -> &'a [Json] {
    item.get(key).and_then(Json::list).unwrap_or_default()
}

/// Byte strings that fail fast past their maximum, by name: written as a type (`path`, `[name]?`), read as `bytes`
/// with that bound.
pub const BYTES: [(&str, u64, &str); 2] = [("name", 255, "a file name (NAME_MAX)"), ("path", 4096, "a path (PATH_MAX)")];

pub(crate) fn kind(item: &Json, key: &str, what: &str) -> Result<Kind, String> {
    let declared = text(item, key, what)?;
    let leaf = declared.trim_start_matches('[').trim_end_matches(['?', ']']);
    if let Some((name, bytes, because)) = BYTES.iter().find(|(name, ..)| *name == leaf) {
        let k = Kind::parse(&declared.replacen(name, "bytes", 1)).ok_or(format!("{what}: bad type"))?;
        return Ok(Kind::Bounded(Box::new(k), Bound { bytes: *bytes, because: (*because).into() }));
    }
    let k=Kind::parse(declared).ok_or(format!("{what}: bad type"))?;
    let Some(value)=item.get("bounds").and_then(|v|v.get(key)) else { return Ok(k) };
    let bytes=match value.get("max") { Some(Json::Number(n)) if *n>=0=>*n as u64,_=>return Err(format!("{what}: max is a nonnegative integer")) };
    let because=value.get("because").and_then(Json::text).unwrap_or_default().to_string();
    if because.trim().is_empty() { return Err(format!("{what}: a bound declares why its byte maximum is correct")) }
    if !k.bytes() { return Err(format!("{what}: a byte bound belongs to string/bytes leaves")) }
    Ok(Kind::Bounded(Box::new(k),Bound { bytes,because }))
}

fn fields(item: &Json, what: &str) -> Result<Vec<Field>, String> {
    let mut out: Vec<Field> = Vec::new();
    for field in list(item, "fields") {
        let name = text(field, "name", what)?;
        if !word(name) || out.iter().any(|f| f.name == name) {
            return Err(format!("{what}.{name}: bad or repeated field name"));
        }
        let kind = kind(field, "type", &format!("{what}.{name}"))?;
        let bits = field.get("bits").map(|_| number(field, "bits", &format!("{what}.{name}"), 63).map(|n| n as u8)).transpose()?;
        let universe = match field.get("universe") {
            Some(Json::Number(n)) if *n >= 0 => Some(Universe::Count(*n as u64)),
            Some(Json::Text(t)) => Some(Universe::Field(t.clone())),
            Some(_) => return Err(format!("{what}.{name}: a universe is a number or a field's name")),
            None => None,
        };
        let default = match field.get("default") {
            Some(Json::Number(n)) => Some(Literal::Int(*n)),
            Some(Json::Bool(b)) => Some(Literal::Bool(*b)),
            Some(Json::Text(t)) => Some(Literal::Text(t.clone())),
            Some(Json::List(l)) if l.is_empty() => Some(Literal::Empty),
            Some(Json::Object(o)) if o.is_empty() => Some(Literal::Empty),
            Some(_) => return Err(format!("{what}.{name}: a default is a number, a bool, a string, [] or {{}}")),
            None => None,
        };
        let because = field.get("because").and_then(Json::text).unwrap_or_default().to_string();
        let id = field.get("id") == Some(&Json::Bool(true));
        let secret = match field.get("secret") {
            None => false, Some(Json::Bool(value)) => *value,
            Some(_) => return Err(format!("{what}.{name}: secret is a boolean")),
        };
        let clock = match field.get("clock") {
            None => false, Some(Json::Bool(value)) => *value,
            Some(_) => return Err(format!("{what}.{name}: clock is a boolean")),
        };
        let integer = |k: &Kind| matches!(k, Kind::Scalar(Scalar::U8 | Scalar::U16 | Scalar::U32 | Scalar::U64 | Scalar::I32 | Scalar::I64));
        if clock && !(integer(&kind) || matches!(&kind, Kind::Optional(k) if integer(k))) {
            return Err(format!("{what}.{name}: a clock is an integer, or an optional one"));
        }
        let omitted = match field.get("omitted") {
            None => false, Some(Json::Bool(value)) => *value,
            Some(_) => return Err(format!("{what}.{name}: omitted is a boolean")),
        };
        if omitted && !(matches!(kind, Kind::List(_)) && default == Some(Literal::Empty)) {
            return Err(format!("{what}.{name}: only a list whose default is empty can be omitted"));
        }
        if let Some(before) = out.last().filter(|before: &&Field| before.omitted && !omitted) {
            return Err(format!("{what}.{name}: {} is omitted when empty, so what follows it is too", before.name));
        }
        out.push(Field { name: name.into(), kind, id, secret, clock, bits, universe, default, because, omitted, doc: doc(field) });
    }
    Ok(out)
}

/// Reads one version's definitions and checks their own rules.
pub fn read(text_: &str, version: u32) -> Result<Definitions, String> {
    from(&Json::parse(text_)?, version)
}

/// One version's definitions from their JSON (`read`), checked.
pub fn from(json: &Json, version: u32) -> Result<Definitions, String> {
    if json.get("version").and_then(Json::number) != Some(i64::from(version)) {
        return Err(format!("version {version}: the file says another version"));
    }
    let mut d = Definitions { version, doc: doc(json), ..Definitions::default() };
    for item in list(json, "classes") {
        let name = text(item, "name", "class")?;
        let (first, last) = (number(item, "first", name, 255)? as u8, number(item, "last", name, 255)? as u8);
        let header = item.get("header").and_then(Json::text).map(String::from);
        let count = item.get("count").and_then(Json::text).map(String::from);
        d.classes.push(Class { name: name.into(), first, last, header, count, doc: doc(item) });
    }
    let mut covered = [0u8; 256];
    for class in &d.classes {
        for n in class.first..=class.last {
            covered[usize::from(n)] += 1;
        }
    }
    // None at all: a version without frames (the parts' definitions, `api`).
    if !d.classes.is_empty() && (covered[0] != 0 || covered[1..].iter().any(|c| *c != 1)) {
        return Err("classes must cover frame types 1..255 once each".into());
    }
    for item in list(json, "types") {
        let name = text(item, "name", "type")?;
        // A scalar's name: a type of that name could not be named.
        if !word(name) || RESERVED.contains(&name) || SCALARS.iter().any(|(s, _)| *s == name) || BYTES.iter().any(|(b, ..)| *b == name) {
            return Err(format!("{name}: bad type name"));
        }
        let kind_ = text(item, "kind", name)?;
        let body = match kind_ {
            "message" => Body::Message(fields(item, name)?),
            "struct" => Body::Struct(fields(item, name)?),
            "enum" => {
                let width = match text(item, "width", name)? {
                    "u8" => Width::U8,
                    "u16" => Width::U16,
                    _ => return Err(format!("{name}: an enum's width is u8 or u16")),
                };
                let max = if width == Width::U8 { 0xff } else { 0xffff };
                let mut values = Vec::new();
                for v in list(item, "values") {
                    values.push((number(v, "id", name, max)? as u16, text(v, "name", name)?.to_string()));
                }
                Body::Enum(width, values)
            }
            "flags" => {
                let mut bits = Vec::new();
                for v in list(item, "bits") {
                    bits.push((number(v, "bit", name, 63)? as u8, text(v, "name", name)?.to_string()));
                }
                Body::Flags(bits)
            }
            "union" => {
                let mut variants = Vec::new();
                for v in list(item, "variants") {
                    let vname = text(v, "name", name)?;
                    let id = number(v, "id", name, 0xffff)? as u16;
                    let kind = if v.get("fields").is_some() {
                        let inline = format!("{name}_{vname}");
                        d.types.push(Type { name: inline.clone(), doc: String::new(), body: Body::Message(fields(v, &inline)?) });
                        Some(Kind::Named(inline))
                    } else if v.get("type").is_some() {
                        Some(kind(v, "type", &format!("{name}.{vname}"))?)
                    } else {
                        None
                    };
                    let limit = v.get("limit").map(|_| number(v, "limit", name, i64::MAX).map(|n| n as u64)).transpose()?;
                    variants.push(Variant { id, name: vname.into(), kind, limit });
                }
                Body::Union(variants)
            }
            other => return Err(format!("{name}: unknown kind {other}")),
        };
        let at = d.types.len() - d.types.iter().rev().take_while(|t| t.name.starts_with(&format!("{name}_")) && matches!(t.body, Body::Message(_))).count();
        d.types.insert(at, Type { name: name.into(), doc: doc(item), body });
    }
    for item in list(json, "queues") {
        let q = |key| number(item, key, "queue", 255).map(|n| n as u8);
        d.queues.push(Queue { queue: number(item, "queue", "queue", 5)? as u8, first: q("first")?, last: q("last")?, doc: doc(item) });
    }
    for item in list(json, "frames") {
        let name = text(item, "name", "frame")?;
        if !word(name) || RESERVED.contains(&name) {
            return Err(format!("{name}: bad frame name"));
        }
        let id = number(item, "id", name, 255)? as u8;
        let content = match item.get("body").and_then(Json::text) {
            Some(body) => Content::Type(body.into()),
            None => Content::Fields(fields(item, name)?),
        };
        d.frames.push(Frame { id, name: name.into(), class: text(item, "class", name)?.into(), doc: doc(item), content });
    }
    for item in list(json, "values") {
        let name = text(item, "name", "value")?;
        let id = number(item, "id", name, 0xffff)? as u16;
        let (object, frame) = (text(item, "object", name)?.into(), text(item, "frame", name)?.into());
        d.values.push(Value { id, name: name.into(), kind: kind(item, "type", name)?, object, frame, doc: doc(item) });
    }
    for item in list(json, "methods") {
        let name = text(item, "name", "method")?;
        let optional = |key: &str| item.get(key).map(|_| kind(item, key, name)).transpose();
        let mut outputs = Vec::new();
        for o in list(item, "outputs") {
            let oname = text(o, "name", name)?;
            outputs.push(Output { id: number(o, "id", name, 0xffff)? as u16, name: oname.into(), kind: kind(o, "type", oname)? });
        }
        d.methods.push(Method {
            id: number(item, "id", name, 0xffff)? as u16,
            name: name.into(),
            doc: doc(item),
            params: text(item, "params", name)?.into(),
            result: optional("result")?,
            outputs,
            slot: optional("slot")?,
            class: text(item, "class", name)?.into(),
            subject: item.get("subject").and_then(Json::text).map(String::from),
            key: item.get("key").map(|value| value.list().and_then(|values| values.iter().map(|v|v.text().map(String::from)).collect::<Option<Vec<_>>>()).ok_or_else(||format!("{name}: key is a list of unique parameter names"))).transpose()?,
            marks: MARKS.map(|m| item.get(m) == Some(&Json::Bool(true))),
        });
    }
    for item in list(json, "codecs") {
        let name = text(item, "name", "codec")?;
        d.codecs.push(Codec { id: number(item, "id", name, 255)? as u8, name: name.into(), doc: doc(item) });
    }
    rules(&d)?;
    Ok(d)
}

fn unique<T: PartialEq>(items: impl Iterator<Item = T> + Clone, what: &str) -> Result<(), String> {
    for (i, a) in items.clone().enumerate() {
        if items.clone().skip(i + 1).any(|b| b == a) {
            return Err(format!("{what} used twice"));
        }
    }
    Ok(())
}

/// Whether `kind` names only known types (and is not `[u8]`: a list of u8 would be varints where `bytes` is raw;
/// one form only).
pub(crate) fn known(d: &Definitions, kind: &Kind) -> bool {
    if kind.frames() { return true }
    match kind {
        Kind::List(inner) if **inner == Kind::Scalar(Scalar::U8) => false,
        // A message's field only (its universe is the field's): never in a list, an optional, a variant, a value.
        Kind::Scalar(Scalar::Ranges) => false,
        Kind::Scalar(_) => true,
        Kind::Named(n) => d.get(n).is_some(),
        Kind::Optional(k) | Kind::List(k) | Kind::Bounded(k,_) => known(d, k),
    }
}

/// Whether a field's declared default is one of its values (and says why it behaves as before).
fn literal(d: &Definitions, f: &Field) -> Result<(), String> {
    let Some(v) = &f.default else { return Ok(()) };
    if f.because.is_empty() {
        return Err("a default says why it behaves as before (because)".into());
    }
    let body = |k: &Kind| if let Kind::Named(n) = k { d.get(n).map(|t| &t.body) } else { None };
    if let (Kind::Bounded(_,b),Literal::Text(t))=(&f.kind,v) {
        if t.len() as u64>b.bytes { return Err("default exceeds its byte bound".into()) }
    }
    let ok = match (f.kind.plain(), v) {
        (Kind::Scalar(s), Literal::Int(n)) if s.range().is_some() => {
            let (min, max) = s.range().unwrap();
            let max = f.bits.map_or(max, |b| (1i128 << b) - 1);
            (min..=max).contains(&i128::from(*n))
        }
        (Kind::Scalar(Scalar::F64), Literal::Int(_)) | (Kind::Scalar(Scalar::Bool), Literal::Bool(_)) => true,
        (Kind::Scalar(Scalar::String), Literal::Text(_)) => true,
        (Kind::Scalar(Scalar::Bytes | Scalar::Ranges) | Kind::List(_), Literal::Empty) => true,
        (k, Literal::Text(t)) => matches!(body(k), Some(Body::Enum(_, values)) if values.iter().any(|(_, n)| n == t)),
        (k, Literal::Int(n)) => matches!(body(k), Some(Body::Flags(_))) && *n >= 0,
        (k, Literal::Empty) => matches!(body(k), Some(Body::Message(_) | Body::Struct(_))),
        _ => false,
    };
    if ok { Ok(()) } else { Err("a default that is not one of its values (an optional has none: absent is none)".into()) }
}

/// A struct field: a fixed-width scalar or an enum.
fn fixed(d: &Definitions, kind: &Kind) -> bool {
    match kind {
        Kind::Scalar(s) => s.width().is_some(),
        Kind::Named(n) => matches!(d.get(n).map(|t| &t.body), Some(Body::Enum(..))),
        _ => false,
    }
}

/// Completeness for shipped definitions; old construct fixtures keep their original contracts.
pub fn bounded(d:&Definitions)->Result<(),String> {
    let check=|name:String,k:&Kind| {
        if k.bytes() && k.bound().is_none() { Err(format!("{name}: missing byte bound")) } else { Ok(()) }
    };
    let fields=|name:&str,fields:&[Field]| fields.iter().try_for_each(|f|check(format!("{name}.{}",f.name),&f.kind));
    for f in &d.frames { fields(&f.name,d.fields(f))?; }
    for t in &d.types {
        match &t.body {
            Body::Message(f)|Body::Struct(f)=>fields(&t.name,f)?,
            Body::Union(v)=>for v in v { if let Some(k)=&v.kind { check(format!("{}.{}",t.name,v.name),k)?; } },
            _=>{},
        }
    }
    for v in &d.values { check(format!("value.{}",v.name),&v.kind)?; }
    for m in &d.methods {
        for (name,k) in [("result",&m.result),("slot",&m.slot)] {
            if let Some(k)=k { check(format!("{}.{name}",m.name),k)?; }
        }
        for o in &m.outputs { check(format!("{}.output.{}",m.name,o.name),&o.kind)?; }
    }
    Ok(())
}

/// A version's own rules (names, numbers, known and finite types, classes), which `read` applies.
pub fn rules(d: &Definitions) -> Result<(), String> {
    unique(d.classes.iter().map(|c| &c.name), "a class name")?;
    unique(d.types.iter().map(|t| &t.name).chain(d.frames.iter().map(|f| &f.name)), "a type or frame name")?;
    unique(d.frames.iter().map(|f| f.id), "a frame id")?;
    for class in &d.classes {
        let header = class.header.as_ref().map(|h| d.get(h).map(|t| &t.body));
        if header.is_some_and(|h| !matches!(h, Some(Body::Message(_)))) {
            return Err(format!("{}: a header is a message", class.name));
        }
        let Some(count) = &class.count else { continue };
        let field = match header {
            Some(Some(Body::Message(fields))) => fields.iter().find(|f| &f.name == count),
            _ => None,
        };
        if field.is_none_or(|f| f.kind != Kind::Scalar(Scalar::U64)) {
            return Err(format!("{}: its count is a u64 field of its header", class.name));
        }
    }
    let unsigned = |k: &Kind| matches!(k, Kind::Scalar(s @ (Scalar::U8 | Scalar::U16 | Scalar::U32 | Scalar::U64)) if s.width().is_some());
    let check = |what: &str, fields: &[Field]| -> Result<(), String> {
        for (i, f) in fields.iter().enumerate() {
            let name = format!("{what}.{}", f.name);
            let universe = match &f.universe {
                Some(Universe::Count(_)) => true,
                Some(Universe::Field(n)) => fields[..i].iter().any(|e| &e.name == n && unsigned(&e.kind)),
                None => false,
            };
            match f.kind == Kind::Scalar(Scalar::Ranges) {
                true if !universe => return Err(format!("{name}: a ranges field names its universe: a number, or an earlier unsigned integer field")),
                false if f.universe.is_some() => return Err(format!("{name}: only a ranges field has a universe")),
                false if !known(d, &f.kind) => return Err(format!("{name}: unknown type")),
                _ => {}
            }
            let width = |k: &Kind| if let Kind::Scalar(s) = k { s.width().unwrap_or(0) * 8 } else { 0 };
            if f.bits.is_some_and(|b| !unsigned(&f.kind) || b == 0 || usize::from(b) >= width(&f.kind)) {
                return Err(format!("{name}: bits are for unsigned integers, fewer than their type's"));
            }
            literal(d, f).map_err(|e| format!("{name}: {e}"))?;
        }
        Ok(())
    };
    for frame in &d.frames {
        let class = d.classes.iter().find(|c| c.name == frame.class).ok_or(format!("{}: unknown class", frame.name))?;
        if !(class.first..=class.last).contains(&frame.id) {
            return Err(format!("{}: id outside its class", frame.name));
        }
        match &frame.content {
            Content::Fields(fields) => check(&frame.name, fields)?,
            Content::Type(t) if matches!(d.get(t).map(|t| &t.body), Some(Body::Message(_))) => {}
            Content::Type(_) => return Err(format!("{}: a body is a message", frame.name)),
        }
        let counted = |k: &Kind| matches!(k.plain(), Kind::List(_) | Kind::Scalar(Scalar::Bytes));
        if class.count.is_some() && !d.fields(frame).first().is_some_and(|f| counted(&f.kind)) {
            return Err(format!("{}: a frame of a counted class holds its items first (a list, or bytes)", frame.name));
        }
    }
    for t in &d.types {
        match &t.body {
            Body::Message(fields) => {
                check(&t.name, fields)?;
            },
            Body::Struct(fields) => {
                if fields.is_empty() || fields.iter().any(|f| !fixed(d, &f.kind) || f.bits.is_some()) {
                    return Err(format!("{}: a struct holds fixed-width fields only, at least one", t.name));
                }
            }
            Body::Enum(_, values) => {
                unique(values.iter().map(|v| v.0), &format!("{}: a value", t.name))?;
                // Unique as the backends write them (`invalid_frame` and `invalidFrame` are one name).
                unique(values.iter().map(|v| camel(&v.1)), &format!("{}: a value name", t.name))?;
                if let Some((_, name)) = values.iter().find(|(_, n)| !(n.starts_with(|c: char| c.is_ascii_lowercase()) && n.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))) {
                    return Err(format!("{}.{name}: bad value name", t.name));
                }
            }
            Body::Flags(bits) => {
                unique(bits.iter().map(|b| b.0), &format!("{}: a bit", t.name))?;
                unique(bits.iter().map(|b| &b.1), &format!("{}: a bit name", t.name))?;
                if let Some((_, name)) = bits.iter().find(|(_, n)| !word(n) || n == "unknown") {
                    return Err(format!("{}.{name}: bad bit name", t.name));
                }
            }
            Body::Union(variants) => {
                unique(variants.iter().map(|v| v.id), &format!("{}: a tag", t.name))?;
                unique(variants.iter().map(|v| &v.name), &format!("{}: a variant name", t.name))?;
                if let Some(v) = variants.iter().find(|v| !word(&v.name) || v.name == "unknown" || v.kind.as_ref().is_some_and(|k| !known(d, k))) {
                    return Err(format!("{}.{}: bad variant", t.name, v.name));
                }
            }
        }
    }
    let mut queued = [0u8; 256];
    for q in &d.queues {
        let class = |n: u8| d.classes.iter().position(|c| (c.first..=c.last).contains(&n));
        if q.first > q.last || class(q.first) != class(q.last) {
            return Err(format!("queue {} [{}, {}]: a range within one class", q.queue, q.first, q.last));
        }
        (q.first..=q.last).for_each(|n| queued[usize::from(n)] += 1);
    }
    if d.queues.is_empty() != d.classes.is_empty() {
        return Err("classes and queues: both or neither".into());
    }
    if !d.queues.is_empty() && (queued[0] != 0 || queued[1..].iter().any(|c| *c != 1)) {
        return Err("queues must cover frame types 1..255 once each".into());
    }
    if let Some(v) = d.values.iter().find(|v| !d.frames.iter().any(|f| f.name == v.frame && f.class == "value")) {
        return Err(format!("value {}: its frame is a frame of class value", v.name));
    }
    unique(d.values.iter().map(|v| v.id), "a value id")?;
    unique(d.values.iter().map(|v| &v.name), "a value name")?;
    if let Some(v) = d.values.iter().find(|v| !known(d, &v.kind) || !word(&v.name)) {
        return Err(format!("value {}: bad name or unknown type", v.name));
    }
    unique(d.methods.iter().map(|m| m.id), "a method id")?;
    // As the backends write them: `files.read` and `files_read` are one name, and a method's outputs are `<Method>Output`.
    let outputs = d.methods.iter().filter(|m| !m.outputs.is_empty()).map(|m| camel(&m.name) + "Output");
    unique(d.methods.iter().map(|m| camel(&m.name)).chain(outputs), "a method name")?;
    for m in &d.methods {
        let what = &m.name;
        if !m.name.split('.').all(word) || m.id == 0 {
            return Err(format!("{what}: bad name or id 0"));
        }
        let Some(Body::Message(params)) = d.get(&m.params).map(|t| &t.body) else { return Err(format!("{what}: params must be a message")) };
        let kinds = m.result.iter().chain(m.slot.iter()).chain(m.outputs.iter().map(|o| &o.kind));
        if kinds.clone().any(|k| !known(d, k)) {
            return Err(format!("{what}: unknown type"));
        }
        unique(m.outputs.iter().map(|o| o.id), &format!("{what}: an output id"))?;
        unique(m.outputs.iter().map(|o| &o.name), &format!("{what}: an output name"))?;
        if !PRIORITIES.contains(&m.class.as_str()) {
            return Err(format!("{what}: unknown class {}", m.class));
        }
        if m.subject.as_ref().is_some_and(|s| !params.iter().any(|f| &f.name == s)) || (m.marks[0] && m.subject.is_none()) {
            return Err(format!("{what}: the subject names a param (and a method that writes to a terminal has one)"));
        }
        if let Some(key) = &m.key {
            let positions: Option<Vec<_>> = key.iter().map(|name|params.iter().position(|f|&f.name == name)).collect();
            if positions.is_none_or(|positions|positions.windows(2).any(|pair|pair[0] >= pair[1])) {
                return Err(format!("{what}: key is a list of unique parameter names"));
            }
            if m.marks[4] && *key != params.iter().map(|f|f.name.clone()).collect::<Vec<_>>() {
                return Err(format!("{what}: a state query keys all params"));
            }
        }
    }
    unique(d.codecs.iter().map(|c| c.id), "a codec id")?;
    unique(d.codecs.iter().map(|c| &c.name), "a codec name")?;
    if let Some(t) = d.types.iter().find(|t| holds(d, &t.name, &t.name, &mut Vec::new())) {
        return Err(format!("{}: holds itself other than through a list", t.name));
    }
    Ok(())
}

/// The types a value of `kind` holds inline (not behind a list).
fn inline(kind: &Kind) -> Option<&str> {
    match kind {
        Kind::Named(name) => Some(name),
        Kind::Optional(inner) | Kind::Bounded(inner,_) => inline(inner),
        _ => None,
    }
}

/// Whether a value of type `from` holds a `target` inline: a type that holds itself that way has no finite value.
fn holds(d: &Definitions, from: &str, target: &str, seen: &mut Vec<String>) -> bool {
    let kinds: Vec<&Kind> = match d.get(from).map(|t| &t.body) {
        Some(Body::Message(fields) | Body::Struct(fields)) => fields.iter().map(|f| &f.kind).collect(),
        Some(Body::Union(variants)) => variants.iter().filter_map(|v| v.kind.as_ref()).collect(),
        _ => Vec::new(),
    };
    kinds.into_iter().filter_map(inline).any(|next| {
        next == target || (!seen.iter().any(|s| s == next) && {
            seen.push(next.to_string());
            holds(d, next, target, seen)
        })
    })
}

/// `new` keeps everything of `old`, in place.
fn prefix<T: PartialEq>(old: &[T], new: &[T]) -> bool {
    new.get(..old.len()) == Some(old)
}

/// The append-only rule from `old` to `new`: everything `old` defined is kept with its numbers, names, kinds and
/// marks; messages and structs only gain fields at their end; enums, flags and unions only gain values.
pub fn check(old: &Definitions, new: &Definitions) -> Result<(), String> {
    let same = |a: &[Field], b: &[Field]| {
        let key = |f: &Field| (f.name.clone(), f.kind.clone(), f.id, f.bits, f.universe.clone(), f.default.clone());
        // A secret mark is capture policy and may be lifted from a value found public; a clock stays a clock.
        a.iter().zip(b).all(|(x, y)| key(x) == key(y) && (!x.clock || y.clock)) && b.len() >= a.len()
    };
    // The spec: "old version should be compat/readable by new code without changes: empty fields gets default/None
    // when struct size is less - default should mean 'behave as before'".
    let declared = |what: &str, a: &[Field], b: &[Field]| match b.iter().skip(a.len()).find(|f| f.default.is_none() && !matches!(f.kind.plain(), Kind::Optional(_))) {
        Some(f) => Err(format!("{what}.{}: a field a version appends declares its default (or is optional), and why it behaves as before", f.name)),
        None => Ok(()),
    };
    if old.classes.iter().map(|c| (&c.name, c.first, c.last, &c.header, &c.count)).ne(new.classes.iter().map(|c| (&c.name, c.first, c.last, &c.header, &c.count))) {
        return Err("classes changed".into());
    }
    if old.queues.iter().map(|q| (q.queue, q.first, q.last)).ne(new.queues.iter().map(|q| (q.queue, q.first, q.last))) {
        return Err("queues changed".into());
    }
    for f in &old.frames {
        let Some(n) = new.frames.iter().find(|n| n.name == f.name) else { return Err(format!("{} was removed", f.name)) };
        let content = match (&f.content, &n.content) {
            (Content::Fields(a), Content::Fields(b)) => same(a, b) && declared(&f.name, a, b).map(|()| true)?,
            (a, b) => a == b,
        };
        if n.id != f.id || n.class != f.class || !content {
            return Err(format!("{}: changed (only appending fields is allowed)", f.name));
        }
    }
    for t in &old.types {
        let Some(n) = new.get(&t.name) else { return Err(format!("{} was removed", t.name)) };
        let kept = match (&t.body, &n.body) {
            (Body::Message(a), Body::Message(b)) | (Body::Struct(a), Body::Struct(b)) => same(a, b) && declared(&t.name, a, b).map(|()| true)?,
            (Body::Enum(w, a), Body::Enum(v, b)) => w == v && a.iter().all(|x| b.contains(x)),
            (Body::Flags(a), Body::Flags(b)) => a.iter().all(|x| b.contains(x)),
            (Body::Union(a), Body::Union(b)) => a.iter().all(|x| b.iter().any(|y| (y.id, &y.name, &y.kind) == (x.id, &x.name, &x.kind))),
            _ => false,
        };
        if !kept {
            return Err(format!("{}: changed (only appending is allowed)", t.name));
        }
    }
    for v in &old.values {
        if !new.values.iter().any(|n| (n.id, &n.name, &n.kind, &n.object, &n.frame) == (v.id, &v.name, &v.kind, &v.object, &v.frame)) {
            return Err(format!("value {}: removed or changed", v.name));
        }
    }
    for m in &old.methods {
        let Some(n) = new.methods.iter().find(|n| n.name == m.name) else { return Err(format!("{} was removed", m.name)) };
        let kept = (n.id, &n.params, &n.result, &n.slot, &n.class, &n.subject, n.marks) == (m.id, &m.params, &m.result, &m.slot, &m.class, &m.subject, m.marks)
            && n.key == m.key && prefix(&m.outputs, &n.outputs);
        if !kept {
            return Err(format!("{}: changed (it may only gain outputs)", m.name));
        }
    }
    for c in &old.codecs {
        if !new.codecs.iter().any(|n| (n.id, &n.name) == (c.id, &c.name)) {
            return Err(format!("codec {}: removed or changed", c.name));
        }
    }
    Ok(())
}

/// Every version in `directory` (`1.json`, `2.json`, ... in order), each checked against the one before.
pub fn versions(directory: &std::path::Path) -> Result<Vec<Definitions>, String> {
    let mut out: Vec<Definitions> = Vec::new();
    for version in 1.. {
        let text = match std::fs::read_to_string(directory.join(format!("{version}.json"))) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => return Err(format!("version {version}: invalid UTF-8")),
            Err(e) => return Err(format!("version {version}: {e}")),
        };
        let next = read(&text, version).map_err(|e| format!("version {version}: {e}"))?;
        if let Some(old) = out.last() {
            check(old, &next).map_err(|e| format!("version {version}: {e}"))?;
        }
        out.push(next);
    }
    if out.is_empty() {
        return Err("no 1.json".into());
    }
    Ok(out)
}

#[cfg(test)]
#[path = "model.test.rs"]
mod tests;
