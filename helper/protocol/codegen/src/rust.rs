//! The Rust a version generates, over `helper/protocol/messages/src/wire.rs` and `derive::Wire`: per type its
//! declaration (its writer and reader come from `#[derive(Wire)]`); the frames (by class, unknown types kept by their
//! class header); the values table; the method descriptors.

use crate::model::{Body, Content, Definitions, Field, Kind, Literal, Scalar, Type, Universe, Width, camel};

const KEYWORDS: [&str; 51] = [
    "as", "async", "await", "break", "const", "continue", "dyn", "else", "enum", "extern", "false", "fn", "for", "if",
    "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "static", "struct", "trait",
    "true", "type", "unsafe", "use", "where", "while", "abstract", "become", "box", "do", "final", "macro", "override",
    "priv", "typeof", "unsized", "virtual", "yield", "try", "gen", "union", "auto", "default",
];

/// A field or variable name, a raw identifier when it is a keyword.
pub fn ident(name: &str) -> String {
    if KEYWORDS.contains(&name) { format!("r#{name}") } else { name.to_string() }
}

fn screaming(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() && i > 0 {
            out.push('_');
        }
        out.push(c.to_ascii_uppercase());
    }
    out
}

/// Whether a type's values compare exactly (no f64 or value inside): it derives Eq, Hash and Ord too.
fn exact(d: &Definitions, k: &Kind, seen: &mut Vec<String>) -> bool {
    if k.frames() { return true }
    match k.plain() {
        Kind::Scalar(s) => !matches!(s, Scalar::F64 | Scalar::Value),
        Kind::Optional(k) | Kind::List(k) | Kind::Bounded(k, _) => exact(d, k, seen),
        Kind::Named(n) if seen.contains(n) => true,
        Kind::Named(n) => {
            seen.push(n.clone());
            match &d.get(n).unwrap().body {
                Body::Message(fields) | Body::Struct(fields) => fields.iter().all(|f| exact(d, &f.kind, seen)),
                Body::Union(variants) => variants.iter().filter_map(|v| v.kind.as_ref()).all(|k| exact(d, k, seen)),
                _ => true,
            }
        }
    }
}

pub(crate) struct Gen<'d> {
    d: &'d Definitions,
    headers: std::collections::BTreeSet<&'d str>,
}

impl<'d> Gen<'d> {
    pub(crate) fn new(d: &'d Definitions) -> Self {
        Gen { d, headers: d.headers() }
    }

    fn body(&self, name: &str) -> &Body {
        &self.d.get(name).unwrap().body
    }

    pub(crate) fn own(&self, k: &Kind) -> String {
        self.owned_in(k, "")
    }

    /// The owned type of `k`, its type names behind `prefix` (`super::` from the methods module).
    fn owned_in(&self, k: &Kind, prefix: &str) -> String {
        if k.frames() { return format!("{prefix}Frames") }
        match k {
            Kind::Bounded(k, _) => self.owned_in(k, prefix),
            Kind::Scalar(s) => match s {
                Scalar::String => "String".into(),
                Scalar::Bytes => "Vec<u8>".into(),
                Scalar::Value => "messages::wire::Value".into(),
                Scalar::Ranges => "Vec<(u64, u64)>".into(),
                _ => s.native().name().into(),
            },
            Kind::Named(n) => format!("{prefix}{}", camel(n)),
            Kind::Optional(k) => format!("Option<{}>", self.owned_in(k, prefix)),
            Kind::List(k) => format!("Vec<{}>", self.owned_in(k, prefix)),
        }
    }

    /// Statements writing `e` (a reference to an owned value of type `k`) in its nested form, or (`body`) as a
    /// container holds it.
    fn put(&self, k: &Kind, e: &str, body: bool) -> String {
        if k.frames() { return format!("({e}).write(out);") }
        match k {
            Kind::Bounded(k, _) => self.put(k, e, body),
            Kind::Scalar(s) => match s.native() {
                Scalar::U8 | Scalar::U16 | Scalar::U32 | Scalar::U64 => format!("messages::wire::varint(out, u64::from(*{e}));"),
                Scalar::I32 | Scalar::I64 => format!("messages::wire::signed(out, i64::from(*{e}));"),
                Scalar::F64 => format!("messages::wire::float(out, *{e});"),
                Scalar::Bool => format!("messages::wire::boolean(out, *{e});"),
                Scalar::String => format!("messages::wire::text(out, {e});"),
                Scalar::Bytes => format!("messages::wire::bytes(out, {e});"),
                Scalar::Value => format!("({e}).write(out);"),
                Scalar::Ranges => unreachable!("a ranges field is written with its universe (message)"),
                Scalar::Object => unreachable!("native object type is u32"),
            },
            Kind::Named(n) => match self.body(n) {
                Body::Message(_) | Body::Struct(_) if !body => format!("messages::wire::sized(out, |out| ({e}).write(out));"),
                _ => format!("({e}).write(out);"),
            },
            Kind::Optional(k) => format!("messages::wire::optional(out, {e}, |out, v| {{ {} }});", self.put(k, "v", false)),
            Kind::List(k) => match &**k {
                Kind::Named(n) if matches!(self.body(n), Body::Struct(_)) => {
                    format!("messages::wire::structs(out, {e}, {}::SIZE, |out, v| v.write(out));", camel(n))
                }
                k => format!("messages::wire::list(out, {e}, |out, v| {{ {} }});", self.put(k, "v", false)),
            },
        }
    }

    pub(crate) fn docs(text: &str, indent: &str) -> String {
        if text.is_empty() { String::new() } else { text.split('\n').map(|l| format!("{indent}/// {l}\n")).collect() }
    }

    /// A declared default as Rust, of the owned type (`owned`) or the reader's; `prefix` reaches the types.
    pub(crate) fn literal(&self, f: &Field, owned: bool, prefix: &str) -> String {
        match (f.default.as_ref().unwrap(), f.kind.plain()) {
            (Literal::Int(n), Kind::Scalar(Scalar::F64)) => format!("{n}.0"),
            (Literal::Int(n), Kind::Named(t)) => format!("{prefix}{}::from({n})", camel(t)),
            (Literal::Int(n), _) => n.to_string(),
            (Literal::Bool(b), _) => b.to_string(),
            (Literal::Text(t), Kind::Scalar(_)) if owned => format!("String::from({t:?})"),
            (Literal::Text(t), Kind::Scalar(_)) => format!("{t:?}"),
            (Literal::Text(t), Kind::Named(e)) => format!("{prefix}{}::{}", camel(e), screaming(&camel(t))),
            _ => "Default::default()".into(),
        }
    }

    /// A message's field written, and read (into `v`): a ranges field with its universe, a field of a few bits
    /// checked against them.
    pub(crate) fn field(&self, f: &Field) -> (String, String) {
        let name = ident(&f.name);
        let value = format!("&self.{name}");
        let universe = |owner: &str| match &f.universe {
            Some(Universe::Count(n)) => format!("{n}u64"),
            Some(Universe::Field(u)) => format!("u64::from({owner}.{})", ident(u)),
            None => unreachable!(),
        };
        if f.kind == Kind::Scalar(Scalar::Ranges) {
            return (
                format!("messages::ranges::write(out, {value}, {});", universe("self")),
                format!("v.{name} = messages::ranges::take(c, {})?;", universe("v")),
            );
        }
        let bits = f.bits.map(|b| format!("\n            (u64::from(v.{name}) >> {b} == 0).then_some(())?;")).unwrap_or_default();
        (self.put(&f.kind, &value, false), format!("v.{name} = {};{bits}", self.take(&f.kind, false)))
    }

    fn take(&self, k: &Kind, body: bool) -> String {
        match k.bound() {
            Some(b) => format!("messages::wire::Limited::limited(c,{})?", b.bytes),
            _ => format!("messages::wire::Element::{}(c)?", if body { "body" } else { "element" }),
        }
    }

    fn rewrite(&self, name: &str, fields: &[Field], fixed: bool) -> String {
        if !self.headers.contains(name) { return String::new() }
        let ty = camel(name);
        let takes: String = fields.iter().map(|f| {
            let take = if fixed { format!("v.{} = {};", ident(&f.name), self.fixed(&f.kind).1) } else { self.field(f).1 };
            format!("        edit.field(\"{}\", |c| {{ {take} Some(()) }}, &mut change)?;\n", f.name)
        }).collect();
        format!("#[allow(unused_mut, unused_variables)]\nimpl {ty} {{\n    /// Edit declared field encodings, preserving unchanged spans, absence and unknown suffixes.\n    /// Replacements must encode the declared field; a missing-prefix insertion is refused.\n    pub fn rewrite<'a>(bytes:&'a[u8], mut change:impl FnMut(messages::wire::Field<'a>)->Option<Vec<u8>>)->Option<Vec<u8>> {{\n        let mut v={ty}::default();\n        let mut edit=messages::wire::Edit::new(bytes);\n{takes}        Some(edit.finish())\n    }}\n}}\n\n")
    }

    /// A message struct declaration backed by `#[derive(Wire)]`.
    fn message_decl(&self, name: &str, doc: &str, fields: &[Field], exact_type: bool) -> String {
        let ty = camel(name);
        let eq = if exact_type { ", Eq, Hash, PartialOrd, Ord" } else { "" };
        let owned: String = fields.iter().map(|f| {
            let mut entries = Vec::new();
            match &f.universe {
                Some(Universe::Count(n)) => entries.push(format!("universe = {n}")),
                Some(Universe::Field(u)) => entries.push(format!("universe = {}", ident(u))),
                None => {}
            }
            if f.default.is_some() { entries.push(format!("default = {}", self.literal(f, true, ""))); }
            entries.extend(f.kind.bound().map(|b| format!("max = {}", b.bytes)));
            entries.extend(f.bits.map(|b| format!("bits = {b}")));
            entries.extend(f.omitted.then(|| "omitted".to_string()));
            let attr = if entries.is_empty() { String::new() } else { format!("    #[wire({})]\n", entries.join(", ")) };
            format!("{}{attr}    pub {}: {},\n", Self::docs(&f.doc, "    "), ident(&f.name), self.own(&f.kind))
        }).collect();
        format!("{}#[derive(Clone, Debug, PartialEq{eq}, Wire)]\npub struct {ty} {{\n{owned}}}\n\n", Self::docs(doc, ""))
    }

    /// One type's `#[derive(Wire)]` declaration, shared by `api` and `versions`.
    pub(crate) fn declaration(&self, t: &Type) -> String {
        let (ty, docs) = (camel(&t.name), Self::docs(&t.doc, ""));
        let is_exact = exact(self.d, &Kind::Named(t.name.clone()), &mut Vec::new());
        let eq = if is_exact { ", Eq, Hash, PartialOrd, Ord" } else { "" };
        match &t.body {
            Body::Struct(fields) => {
                let owned: String = fields.iter().map(|f| {
                    let default = f.default.as_ref().map(|_| format!("    #[wire(default = {})]\n", self.literal(f, true, ""))).unwrap_or_default();
                    format!("{}{default}    pub {}: {},\n", Self::docs(&f.doc, "    "), ident(&f.name), self.own(&f.kind))
                }).collect();
                format!("{docs}#[derive(Clone, Copy, Debug, PartialEq{eq}, Wire)]\n#[wire(fixed)]\npub struct {ty} {{\n{owned}}}\n\n")
            }
            Body::Flags(bits) => {
                let fields: String = bits.iter().map(|(b, n)| format!("    #[wire(bit = {b})]\n    pub {}: bool,\n", ident(n))).collect();
                format!("{docs}#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Wire)]\n#[wire(flags)]\npub struct {ty} {{\n{fields}    /// Bits this version does not name, kept.\n    pub unknown: u64,\n}}\n\n")
            }
            Body::Message(fields) => self.message_decl(&t.name, &t.doc, fields, is_exact),
            Body::Enum(width, values) => {
                let entries: Vec<String> = values.iter().map(|(n, v)| format!("{v} = {n}")).collect();
                let width = if *width == Width::U8 { "u8" } else { "u16" };
                format!("{docs}/// Open: a number this version does not name is kept.\n#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Wire)]\n#[wire({width}, {})]\npub struct {ty}(pub u16);\n\n", entries.join(", "))
            }
            Body::Union(variants) => {
                let cases: String = variants.iter().map(|v| {
                    let max = v.kind.as_ref().and_then(|k| k.bound()).map(|b| format!(", max = {}", b.bytes)).unwrap_or_default();
                    let holds = v.kind.as_ref().map(|k| format!("({})", self.own(k))).unwrap_or_default();
                    format!("    #[wire(id = {}{max})]\n    {}{holds},\n", v.id, camel(&v.name))
                }).collect();
                format!("{docs}#[derive(Clone, Debug, PartialEq{eq}, Wire)]\npub enum {ty} {{\n{cases}    /// A variant this version does not know: its tag and its bytes, kept.\n    Unknown(u16, Vec<u8>),\n}}\n\n")
            }
        }
    }

    /// All types' `#[derive(Wire)]` declarations for `d`.
    pub(crate) fn declarations(&self) -> String {
        self.d.types.iter().map(|t| self.declaration(t)).collect()
    }

    /// The width and reader of a fixed-width struct field, shared by decoding and comparison.
    pub(crate) fn fixed(&self, k: &Kind) -> (usize, String) {
        match k {
            Kind::Scalar(Scalar::Bool) => (1, "match c.fixed::<1>()?[0] { 0 => false, 1 => true, _ => return None }".into()),
            Kind::Scalar(s) => (s.width().unwrap(), format!("{}::from_le_bytes(c.fixed()?)", s.native().name())),
            Kind::Named(n) => match self.body(n) {
                Body::Enum(Width::U8, _) => (1, format!("{}::from(u16::from(c.fixed::<1>()?[0]))", camel(n))),
                _ => (2, format!("{}::from(u16::from_le_bytes(c.fixed()?))", camel(n))),
            },
            _ => unreachable!(),
        }
    }

    /// Reads a top-level value of kind `k` (a container's bytes) and writes one.
    pub(crate) fn top(&self, k: Option<&Kind>, prefix: &str) -> (String, String, String) {
        match k {
            None => ("()".into(), "bytes.is_empty().then_some(())".into(), String::new()),
            Some(k) => (
                self.owned_in(k, prefix),
                format!("{{ let c = &mut messages::wire::Cursor::new(bytes); Some({}) }}", self.take(k, true)),
                self.put(k, "v", true),
            ),
        }
    }
}

/// Collect all named types transitively referenced by `kind`.
fn collect_kind<'d>(d: &'d Definitions, kind: &'d Kind, seen: &mut std::collections::BTreeSet<&'d str>) {
    match kind {
        Kind::Named(name) => collect_type(d, name, seen),
        Kind::Optional(inner) | Kind::List(inner) | Kind::Bounded(inner, _) => collect_kind(d, inner, seen),
        Kind::Scalar(_) => {}
    }
}

fn collect_type<'d>(d: &'d Definitions, name: &'d str, seen: &mut std::collections::BTreeSet<&'d str>) {
    if !seen.insert(name) {
        return;
    }
    let Some(t) = d.get(name) else { return };
    match &t.body {
        Body::Message(fields) | Body::Struct(fields) => {
            for f in fields {
                collect_kind(d, &f.kind, seen);
            }
        }
        Body::Union(variants) => {
            for v in variants {
                if let Some(kind) = &v.kind {
                    collect_kind(d, kind, seen);
                }
            }
        }
        Body::Enum(..) | Body::Flags(..) => {}
    }
}

/// The Rust for one version, as a module's contents (it names the runtime `messages::wire`).
pub fn generate(d: &Definitions) -> String {
    let (live, legacy) = generate_split(d);
    live + &legacy
}

/// Split the version's Rust into:
/// - `live`: frames, their transitively reachable types, capture Mosh types, error codes, and codecs (everything live code reads).
/// - `legacy`: unreferenced legacy method/value types, `VALUES`/`ValueData`, and `METHODS`/`methods` (retained for tests).
pub fn generate_split(d: &Definitions) -> (String, String) {
    let g = Gen::new(d);
    let mut live_types = std::collections::BTreeSet::new();
    for c in &d.classes {
        if let Some(h) = &c.header {
            collect_type(d, h, &mut live_types);
        }
    }
    for f in &d.frames {
        match &f.content {
            Content::Type(name) => collect_type(d, name, &mut live_types),
            Content::Fields(fields) => {
                for field in fields {
                    collect_kind(d, &field.kind, &mut live_types);
                }
            }
        }
    }
    for t in &d.types {
        if t.name.starts_with("capture_mosh") || matches!(t.name.as_str(), "error_code" | "identity") {
            collect_type(d, &t.name, &mut live_types);
        }
    }

    let mut out = format!("// Generated by helper/protocol/codegen from helper/protocol/messages/versions/{}.json: do not edit.\n\npub const VERSION: u32 = {};\n\nuse derive::Wire;\n\n", d.version, d.version);
    let mut legacy = String::new();
    if crate::model::bounded(d).is_ok() {
        if let Some((body, envelope)) = d.staging().expect("finite upload envelope") {
            out += &format!("/// Maximum raw upload chunk; metadata is additional.\npub const CALL_BODY_LIMIT: u64 = {body};\n/// Largest encoded upload envelope, including length prefixes.\npub const CALL_BODY_ENVELOPE: u64 = {envelope};\n/// One byte quota for ALL outstanding staged bodies/params, on every method.\npub const STAGING_LIMIT: u64 = CALL_BODY_LIMIT + CALL_BODY_ENVELOPE;\n\n");
        }
    }
    for t in &d.types {
        let target = if live_types.contains(t.name.as_str()) { &mut out } else { &mut legacy };
        *target += &g.declaration(t);
        match &t.body {
            Body::Message(fields) => *target += &g.rewrite(&t.name, fields, false),
            Body::Struct(fields) => *target += &g.rewrite(&t.name, fields, true),
            Body::Union(variants) => {
                let limits: String = variants.iter().filter_map(|v| v.limit.map(|l| format!("            {} => Some({l}),\n", v.id))).collect();
                *target += &format!("impl {} {{\n    /// How long (ms) an item of the kind `tag` lives (a log's item kinds); None: no limit, or a kind this version does\n    /// not know.\n    pub fn limit(tag: u16) -> Option<u64> {{\n        match tag {{\n{limits}            _ => None,\n        }}\n    }}\n}}\n\n", camel(&t.name));
            }
            _ => {}
        }
    }
    // Frames: a message per frame with fields (its body), then the frame enums.
    for f in &d.frames {
        if let Content::Fields(fields) = &f.content {
            let is_exact = fields.iter().all(|field| exact(d, &field.kind, &mut Vec::new()));
            out += &g.message_decl(&f.name, &f.doc, fields, is_exact);
        }
    }
    let classes: String = d.classes.iter().map(|c| format!("    messages::wire::Class {{ name: \"{}\", first: {}, last: {}, header: {} }},\n", c.name, c.first, c.last, c.header.is_some())).collect();
    out += &format!("/// Frame type numbers by class (the same in every version).\npub const CLASSES: [messages::wire::Class; {}] = [\n{classes}];\n\n", d.classes.len());
    let queues: String = d.queues.iter().map(|q| format!("    ({}, {}, {}),\n", q.first, q.last, q.queue)).collect();
    out += &format!("/// Frame type numbers [first, last] by queue (integration.md 1.10; 0: none), the same in every version.\npub const QUEUES: [(u8, u8, u8); {}] = [\n{queues}];\n\n/// The queue of a frame type, known or not.\npub fn queue(kind: u8) -> u8 {{\n    QUEUES.iter().find(|q| (q.0..=q.1).contains(&kind)).map_or(0, |q| q.2)\n}}\n\n", d.queues.len());
    let headed: Vec<_> = d.classes.iter().filter(|c| c.header.is_some()).collect();
    let header_cases: String = headed.iter().map(|c| format!("    {}({}),\n", camel(&c.name), camel(c.header.as_ref().unwrap()))).collect();
    let header_reads: String = headed.iter().map(|c| format!("            {} => Self::{}({{ let h = c.container(bytes?); c.enter(h, <{} as messages::wire::Element>::body)? }}),\n", d.classes.iter().position(|x| x.name == c.name).unwrap(), camel(&c.name), camel(c.header.as_ref().unwrap()))).collect();
    let header_writes: String = headed.iter().map(|c| format!("            Self::{}(h) => messages::wire::sized(out, |out| h.write(out)),\n", camel(&c.name))).collect();
    out += &format!("/// A frame's channel header, by class.\n#[derive(Clone, Debug, Default, PartialEq)]\npub enum Header {{\n    #[default]\n    None,\n{header_cases}}}\n\nimpl Header {{\n    pub fn write(&self, out: &mut Vec<u8>) {{\n        match self {{\n            Self::None => {{}}\n{header_writes}        }}\n    }}\n\n    /// The header of a frame of class `class` (an index into CLASSES).\n    pub fn read(class: usize, bytes: Option<&[u8]>) -> Option<Self> {{\n        Self::read_at(class, bytes, &mut messages::wire::Cursor::new(&[]))\n    }}\n\n    fn read_at(class: usize, bytes: Option<&[u8]>, c: &mut messages::wire::Cursor<'_>) -> Option<Self> {{\n        Some(match class {{\n{header_reads}            _ => Self::None,\n        }})\n    }}\n}}\n\n");
    let body_type = |f: &crate::model::Frame| match &f.content {
        Content::Fields(_) => camel(&f.name),
        Content::Type(t) => camel(t),
    };
    let header_of = |f: &crate::model::Frame| d.class(f).header.as_ref().map(|h| camel(h));
    // A counted class's frames: the header field that holds the length of the body's first field.
    let counted = |f: &crate::model::Frame| d.class(f).count.as_ref().map(|c| (ident(c), ident(&d.fields(f)[0].name)));
    let fcases: String = d.frames.iter().map(|f| match header_of(f) {
        Some(h) => format!("    {}({h}, {}),\n", camel(&f.name), body_type(f)),
        None => format!("    {}({}),\n", camel(&f.name), body_type(f)),
    }).collect();
    let kinds: String = d.frames.iter().map(|f| format!("            Self::{}(..) => {},\n", camel(&f.name), f.id)).collect();
    let reads: String = d.frames.iter().map(|f| match (header_of(f), counted(f)) {
        (Some(_), Some((count, first))) => format!(
            "            ({0}, Header::{1}(h)) => {{\n                let b = <{3} as messages::wire::Element>::body(c)?;\n                (h.{count} == b.{first}.len() as u64).then_some(())?;\n                Self::{2}(h, b)\n            }}\n",
            f.id, camel(&d.class(f).name), camel(&f.name), body_type(f)
        ),
        (Some(_), None) => format!("            ({0}, Header::{1}(h)) => Self::{2}(h, <{3} as messages::wire::Element>::body(c)?),\n", f.id, camel(&d.class(f).name), camel(&f.name), body_type(f)),
        (None, _) => format!("            ({0}, _) => Self::{1}(<{2} as messages::wire::Element>::body(c)?),\n", f.id, camel(&f.name), body_type(f)),
    }).collect();
    let headers: String = d.frames.iter().map(|f| match header_of(f) {
        Some(_) => format!("            Self::{}(h, _) => Header::{}(h.clone()),\n", camel(&f.name), camel(&d.class(f).name)),
        None => format!("            Self::{}(_) => Header::None,\n", camel(&f.name)),
    }).collect();
    let writes: String = d.frames.iter().map(|f| match (header_of(f), counted(f)) {
        // A counted frame's header says what its body holds: filled here.
        (Some(h), Some((count, first))) => format!("            Self::{0}(h, b) => {{\n                messages::wire::sized(out, |out| {h} {{ {count}: b.{first}.len() as u64, ..h.clone() }}.write(out));\n                b.write(out);\n            }}\n", camel(&f.name)),
        (Some(_), None) => format!("            Self::{0}(h, b) => {{\n                messages::wire::sized(out, |out| h.write(out));\n                b.write(out);\n            }}\n", camel(&f.name)),
        (None, _) => format!("            Self::{0}(b) => b.write(out),\n", camel(&f.name)),
    }).collect();
    out += &format!(
        "/// Every frame this version knows, and the ones it does not (kept by their class header).\n#[derive(Clone, Debug, PartialEq)]\npub enum Frame {{\n{fcases}    Unknown {{ kind: u8, header: Header, body: Vec<u8> }},\n}}\n\nimpl Frame {{\n    pub fn kind(&self) -> u8 {{\n        match self {{\n{kinds}            Self::Unknown {{ kind, .. }} => *kind,\n        }}\n    }}\n\n    /// Its channel header (a class's, or none).\n    pub fn header(&self) -> Header {{\n        match self {{\n{headers}            Self::Unknown {{ header, .. }} => header.clone(),\n        }}\n    }}\n\n    /// Type, size (varint), the class header, the body.\n    pub fn write(&self, out: &mut Vec<u8>) {{\n        out.push(self.kind());\n        messages::wire::sized(out, |out| match self {{\n{writes}            Self::Unknown {{ header, body, .. }} => {{\n                header.write(out);\n                out.extend(body);\n            }}\n        }});\n    }}\n\n    /// A frame from its type, class, header bytes and body bytes; None when it does not read whole.\n    pub fn read(kind: u8, class: usize, header: Option<&[u8]>, body: &[u8]) -> Option<Self> {{\n        Self::read_at(kind, class, header, &mut messages::wire::Cursor::new(body).frame(body)?)\n    }}\n\n    fn read_at(kind: u8, class: usize, header: Option<&[u8]>, c: &mut messages::wire::Cursor<'_>) -> Option<Self> {{\n        let header = Header::read_at(class, header, c)?;\n        Some(match (kind, header) {{\n{reads}            (kind, header) => Self::Unknown {{ kind, header, body: c.rest().to_vec() }},\n        }})\n    }}\n}}\n\nimpl<'a> messages::wire::Element<'a> for Frame {{\n    fn element(c: &mut messages::wire::Cursor<'a>) -> Option<Self> {{\n        let (kind, class, header, body) = messages::wire::frame(c, &CLASSES)?;\n        let f = c.frame(body)?;\n        c.enter(f, |f| Self::read_at(kind, class, header, f))\n    }}\n}}\n\n/// The frames of a body (frames back to back); None ends it: a frame that does not read whole (its size, its header,\n/// a known body, a count its body disagrees with) leaves the rest unread.\npub fn frames(body: &[u8]) -> impl Iterator<Item = Option<Frame>> + '_ {{\n    let mut broken = false;\n    messages::wire::frames(body, &CLASSES).map_while(move |raw| {{\n        (!broken).then_some(())?;\n        let frame = raw.and_then(|(kind, class, header, body)| Frame::read(kind, class, header, body));\n        broken = frame.is_none();\n        Some(frame)\n    }})\n}}\n\n"
    );
    out += include_str!("rust.frames");
    let codecs: String = d.codecs.iter().map(|c| format!("    ({}, \"{}\"),\n", c.id, c.name)).collect();
    out += &format!("/// Codecs of a packet body's first byte.\npub const CODECS: [(u8, &str); {}] = [\n{codecs}];\n\n", d.codecs.len());
    // Values: id -> type (legacy; compiled under test).
    let vcases: String = d.values.iter().map(|v| format!("    {}({}),\n", camel(&v.name), g.own(&v.kind))).collect();
    let vids: String = d.values.iter().map(|v| format!("            Self::{}(_) => {},\n", camel(&v.name), v.id)).collect();
    let vreads: String = d.values.iter().map(|v| {
        let (_, read_, _) = g.top(Some(&v.kind), "");
        format!("            {} => Self::{}({read_}?),\n", v.id, camel(&v.name))
    }).collect();
    let vwrites: String = d.values.iter().map(|v| format!("            Self::{}(v) => {{ {} }}\n", camel(&v.name), g.put(&v.kind, "v", true))).collect();
    let frame_id = |name: &str| d.frames.iter().find(|f| f.name == name).unwrap().id;
    let vtable: String = d.values.iter().map(|v| format!("    ({}, \"{}\", \"{}\", {}),\n", v.id, v.name, v.object, frame_id(&v.frame))).collect();
    legacy += &format!(
        "/// Values by id (id, name, what object they are about, the frame type that carries them).\npub const VALUES: [(u16, &str, &str, u8); {}] = [\n{vtable}];\n\n/// A value's data, by its id.\n#[derive(Clone, Debug, PartialEq)]\npub enum ValueData {{\n{vcases}    Unknown(u16, Vec<u8>),\n}}\n\nimpl ValueData {{\n    pub fn id(&self) -> u16 {{\n        match self {{\n{vids}            Self::Unknown(id, _) => *id,\n        }}\n    }}\n\n    pub fn read(id: u16, bytes: &[u8]) -> Option<Self> {{\n        Some(match id {{\n{vreads}            id => Self::Unknown(id, bytes.to_vec()),\n        }})\n    }}\n\n    pub fn write(&self, out: &mut Vec<u8>) {{\n        match self {{\n{vwrites}            Self::Unknown(_, bytes) => out.extend(bytes),\n        }}\n    }}\n}}\n\n",
        d.values.len()
    );
    // Methods: a descriptor each (legacy; compiled under test).
    let mut methods = String::new();
    let mut table = String::new();
    let mut keys = String::new();
    for m in &d.methods {
        let fields = d.keys(m);
        let key = fields.as_ref().map_or("None".to_string(), |fields| format!("Some(&[{}])", fields.iter().map(|f| format!("\"{}\"", f.name)).collect::<Vec<_>>().join(", ")));
        let declarations = fields.as_ref().map_or(String::new(), |_| format!("    const KEY: Option<&'static [&'static str]> = {key};\n    fn key(params: &Self::Params) -> Option<Vec<u8>> {{ self::key(Self::ID,&params.encoded()) }}\n"));
        if let Some(selected) = fields {
            let params = camel(&m.params);
            let code = if m.marks[4] { format!("super::{params}::decode(bytes)?; Some(bytes.to_vec())") } else {
                let Body::Message(fields) = &d.get(&m.params).unwrap().body else { unreachable!("method params are a message") };
                let mut code = format!("let mut cursor = messages::wire::Cursor::new(bytes); let c = &mut cursor; let mut v = super::{params}::default(); let mut key = Vec::new(); let out = &mut key;\n");
                for f in fields {
                    let selected = selected.iter().any(|field| field.name == f.name);
                    let (write, read) = g.field(f);
                    code += &format!("if c.more() {{ {} {read} {} }}{}\n", if selected { "let mut before = *c;" } else { "" }, if selected { "out.extend(before.take(before.left()-c.left()).expect(\"key reader advanced within params\"));" } else { "" }, if selected { format!(" else {{ let params = &v; {} }}", write.replace("self.", "params.")) } else { String::new() });
                }
                code + "Some(key)"
            };
            keys += &format!("        {} => {{ {code} }},\n", m.id);
        }

        let state = m.marks[4];
        let ty = camel(&m.name);
        let (result, read_result, write_result) = g.top(m.result.as_ref(), "super::");
        let (slot, read_slot, write_slot) = g.top(m.slot.as_ref(), "super::");
        let (output, read_output, write_output) = if m.outputs.is_empty() {
            ("()".to_string(), "{ let _ = (id, bytes); None }".to_string(), "{ let _ = (v, out); 0 }".to_string())
        } else {
            let name = format!("{ty}Output");
            let cases: String = m.outputs.iter().map(|o| format!("    {}({}),\n", camel(&o.name), g.owned_in(&o.kind, "super::"))).collect();
            methods += &format!("/// {}'s outputs.\n#[derive(Clone, Debug, PartialEq)]\npub enum {name} {{\n{cases}}}\n\n", m.name);
            let reads: String = m.outputs.iter().map(|o| format!("            {} => {name}::{}({}?),\n", o.id, camel(&o.name), g.top(Some(&o.kind), "super::").1)).collect();
            let writes: String = m.outputs.iter().map(|o| format!("            {name}::{}(v) => {{ {} {} }}\n", camel(&o.name), g.put(&o.kind, "v", true), o.id)).collect();
            (name, format!("Some(match id {{\n{reads}            _ => return None,\n        }})"), format!("match v {{\n{writes}        }}"))
        };
        methods += &format!(
            "/// {}{}\npub struct {ty};\n\nimpl messages::wire::Method for {ty} {{\n    const ID: u16 = {};\n    const NAME: &'static str = \"{}\";\n    const STATE: bool = {state};\n{declarations}    type Params = {};\n    type Result = {result};\n    type Output = {output};\n    type Slot = {slot};\n}}\n\n#[allow(unused_variables)]\nimpl {ty} {{\n    pub fn read_result(bytes: &[u8]) -> Option<{result}> {{\n        {read_result}\n    }}\n\n    pub fn write_result(v: &{result}, out: &mut Vec<u8>) {{\n        {write_result}\n    }}\n\n    pub fn read_output(id: u16, bytes: &[u8]) -> Option<{output}> {{\n        {read_output}\n    }}\n\n    /// Writes an output; its id.\n    pub fn write_output(v: &{output}, out: &mut Vec<u8>) -> u16 {{\n        {write_output}\n    }}\n\n    pub fn read_slot(bytes: &[u8]) -> Option<{slot}> {{\n        {read_slot}\n    }}\n\n    pub fn write_slot(v: &{slot}, out: &mut Vec<u8>) {{\n        {write_slot}\n    }}\n}}\n\n",
            m.name,
            if m.doc.is_empty() { String::new() } else { format!(": {}", m.doc) },
            m.id,
            m.name,
            format!("super::{}", camel(&m.params))
        );
        table += &format!(
            "    messages::wire::MethodInfo {{ id: {}, name: \"{}\", class: \"{}\", subject: {}, writes: {}, subscription: {}, poll: {}, body: {}, state: {state}, key: {key} }},\n",
            m.id, m.name, m.class, m.subject.as_ref().map_or("None".into(), |s| format!("Some(\"{s}\")")), m.marks[0], m.marks[1], m.marks[2], m.marks[3]
        );
    }
    methods += &format!("/// An encoded parameter key; scope by method, viewer, route and incarnation.\n/// Selected fields keep unknown nested tails; state queries keep every original param byte.\n#[allow(unused_variables, unused_assignments, unused_mut)]\npub fn key(method: u16, bytes: &[u8]) -> Option<Vec<u8>> {{\n    match method {{\n{keys}        _ => None,\n    }}\n}}\n\n");
    legacy += &format!("/// Every method of this version.\npub const METHODS: [messages::wire::MethodInfo; {}] = [\n{table}];\n\n/// A descriptor per method: its params, result, outputs and slot, and how they read and write.\npub mod methods {{\n    #[allow(unused_imports)]\n    use super::*;\n{}}}\n\n", d.methods.len(), indent(&methods));
    (out, legacy)
}

fn indent(text: &str) -> String {
    text.lines().map(|l| if l.is_empty() { "\n".to_string() } else { format!("    {l}\n") }).collect()
}
