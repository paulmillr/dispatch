//! The Rust a version generates, over `helper/protocol/messages/src/wire.rs`: per type its owned form, its writer and its
//! one reader (`wire::Element`, straight into the owned form); the frames (by class, unknown types kept by their class
//! header); the values table; the method descriptors; the definitions as data (`schema`).

use crate::model::{Body, Content, Definitions, Field, Kind, Literal, Scalar, Universe, Width, camel};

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

/// `encoded` and `decode` of a type whose `Element` form is its top-level form (enums, flags, structs).
const TOP: &str = "\n    pub fn encoded(&self) -> Vec<u8> {\n        let mut out = Vec::new();\n        self.write(&mut out);\n        out\n    }\n\n    pub fn decode(bytes: &[u8]) -> Option<Self> {\n        <Self as messages::wire::Element>::body(&mut messages::wire::Cursor::new(bytes))\n    }\n";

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
            Kind::Bounded(k,_) => self.owned_in(k,prefix),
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
            Kind::Bounded(k,_) => self.put(k,e,body),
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

    fn fields_out(&self, fields: &[Field]) -> String {
        fields.iter().map(|f| format!("{}    pub {}: {},\n", Self::docs(&f.doc, "    "), ident(&f.name), self.own(&f.kind))).collect()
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

    /// A `Default` for a type with declared defaults (else derived).
    fn defaults(&self, ty: &str, fields: &[Field]) -> String {
        if fields.iter().all(|f| f.default.is_none()) {
            return String::new();
        }
        let values: String = fields.iter().map(|f| format!("            {}: {},\n", ident(&f.name), if f.default.is_some() { self.literal(f, true, "") } else { "Default::default()".into() })).collect();
        format!("impl Default for {ty} {{\n    fn default() -> Self {{\n        Self {{\n{values}        }}\n    }}\n}}\n\n")
    }

    /// A message's field written, and read (into `v`): a ranges field with its universe, a field of a few bits
    /// checked against them.
    pub(crate) fn field(&self, f: &Field) -> (String, String) {
        self.field_as(f, &format!("&self.{}", ident(&f.name)))
    }

    fn field_as(&self, f: &Field, value: &str) -> (String, String) {
        let name = ident(&f.name);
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
        (self.put(&f.kind, value, false), format!("v.{name} = {};{bits}",self.take(&f.kind,false)))
    }

    fn take(&self,k:&Kind,body:bool)->String {
        match k.bound() {
            Some(b)=>format!("messages::wire::Limited::limited(c,{})?",b.bytes),
            _=>format!("messages::wire::Element::{}(c)?",if body { "body" } else { "element" }),
        }
    }

    fn rewrite(&self, name: &str, fields: &[Field], fixed: bool) -> String {
        if !self.headers.contains(name) { return String::new() }
        let ty=camel(name);
        let view=format!("{ty}::default()");
        let takes:String=fields.iter().map(|f| {
            let take=if fixed { format!("v.{} = {};",ident(&f.name),self.fixed(&f.kind).1) } else { self.field(f).1 };
            format!("        edit.field(\"{}\", |c| {{ {take} Some(()) }}, &mut change)?;\n",f.name)
        }).collect();
        format!("#[allow(unused_mut, unused_variables)]\nimpl {ty} {{\n    /// Edit declared field encodings, preserving unchanged spans, absence and unknown suffixes.\n    /// Replacements must encode the declared field; a missing-prefix insertion is refused.\n    pub fn rewrite<'a>(bytes:&'a[u8], mut change:impl FnMut(messages::wire::Field<'a>)->Option<Vec<u8>>)->Option<Vec<u8>> {{\n        let mut v={view};\n        let mut edit=messages::wire::Edit::new(bytes);\n{takes}        Some(edit.finish())\n    }}\n}}\n\n")
    }

    /// A message (or a frame's fields) named `name`: owned, its writer and its reader.
    fn message(&self, name: &str, doc: &str, fields: &[Field], out: &mut String) {
        let ty = camel(name);
        let derive = if fields.iter().any(|f| f.default.is_some()) { "#[derive(Clone, Debug, PartialEq)]" } else { "#[derive(Clone, Debug, Default, PartialEq)]" };
        *out += &format!("{}{derive}\npub struct {ty} {{\n{}}}\n\n{}", Self::docs(doc, ""), self.fields_out(fields), self.defaults(&ty, fields));
        let mut puts = String::new();
        for f in fields {
            let put = self.field(f).0;
            puts += &format!("        {put}\n");
        }
        let takes: String = fields.iter().map(|f| format!("        if c.more() {{\n            {}\n        }}\n", self.field(f).1)).collect();
        *out += &format!(
            "#[allow(unused_variables)]\nimpl {ty} {{\n    /// Its body, as a container holds it.\n    pub fn write(&self, out: &mut Vec<u8>) {{\n{puts}    }}\n{TOP}}}\n\nimpl<'a> messages::wire::Element<'a> for {ty} {{\n    fn element(c: &mut messages::wire::Cursor<'a>) -> Option<Self> {{\n        c.nested(Self::body)\n    }}\n\n    #[allow(unused_mut, unused_variables)]\n    fn body(c: &mut messages::wire::Cursor<'a>) -> Option<Self> {{\n        let mut v = Self::default();\n{takes}        Some(v)\n    }}\n}}\n\n{}",
            put(&ty, "messages::wire::sized(out, |out| self.write(out))", "")
        );
        *out += &self.rewrite(name,fields,false);
    }

    fn structure(&self, name: &str, doc: &str, fields: &[Field], out: &mut String) {
        let ty = camel(name);
        let size: usize = fields.iter().map(|f| self.fixed(&f.kind).0).sum();
        let mut puts = String::new();
        let mut takes = String::new();
        for f in fields {
            let name = ident(&f.name);
            let (w, take) = self.fixed(&f.kind);
            let put = match &f.kind {
                Kind::Scalar(Scalar::Bool) => format!("out.push(u8::from(self.{name}));"),
                Kind::Scalar(_) => format!("out.extend(self.{name}.to_le_bytes());"),
                Kind::Named(_) if w == 1 => format!("out.push(self.{name}.number() as u8);"),
                Kind::Named(_) => format!("out.extend(self.{name}.number().to_le_bytes());"),
                _ => unreachable!(),
            };
            puts += &format!("        {put}\n");
            takes += &format!("        if c.more() {{\n            v.{name} = {take};\n        }}\n");
        }
        *out += &format!(
            "{}#[derive(Clone, Copy, Debug, {}{}PartialEq)]\npub struct {ty} {{\n{}}}\n\n{}impl {ty} {{\n    pub const SIZE: usize = {size};\n\n    pub fn write(&self, out: &mut Vec<u8>) {{\n{puts}    }}\n{TOP}}}\n\nimpl<'a> messages::wire::Element<'a> for {ty} {{\n    const FIXED: Option<usize> = Some({size});\n\n    fn element(c: &mut messages::wire::Cursor<'a>) -> Option<Self> {{\n        c.nested(Self::body)\n    }}\n\n    fn body(c: &mut messages::wire::Cursor<'a>) -> Option<Self> {{\n        let mut v = Self::default();\n{takes}        Some(v)\n    }}\n}}\n\n",
            Self::docs(doc, ""),
            if fields.iter().any(|f| f.default.is_some()) { "" } else { "Default, " },
            if fields.iter().all(|f|matches!(f.kind,Kind::Scalar(Scalar::U8|Scalar::U16|Scalar::U32|Scalar::U64|Scalar::I32|Scalar::I64|Scalar::Bool)|Kind::Named(_))) { "Eq, " } else { "" },
            self.fields_out(fields),
            self.defaults(&ty, fields)
        );
        *out += &put(&ty, "messages::wire::sized(out, |out| self.write(out))", &format!("const FIXED: Option<usize> = Some({size}); "));
        *out += &self.rewrite(name,fields,true);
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

    fn enumeration(&self, name: &str, doc: &str, width: Width, values: &[(u16, String)], out: &mut String) {
        let ty = camel(name);
        let consts: String = values.iter().map(|(n, v)| format!("    pub const {}: {ty} = {ty}({n});\n", screaming(&camel(v)))).collect();
        let names: String = values.iter().map(|(n, v)| format!("            {n} => Some(\"{v}\"),\n")).collect();
        let read = match width {
            Width::U8 => "c.byte().map(|b| Self(b.into()))",
            Width::U16 => "c.unsigned(0xffff).map(|n| Self(n as u16))",
        };
        let write = match width {
            Width::U8 => "out.push(self.0 as u8);",
            Width::U16 => "messages::wire::varint(out, self.0.into());",
        };
        *out += &format!(
            "{}/// Open: a number this version does not name is kept.\n#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]\npub struct {ty}(pub u16);\n\nimpl {ty} {{\n{consts}\n    pub fn from(number: u16) -> Self {{\n        Self(number)\n    }}\n\n    pub fn number(self) -> u16 {{\n        self.0\n    }}\n\n    /// Its name in the definitions; None for a number this version does not name.\n    pub fn name(self) -> Option<&'static str> {{\n        match self.0 {{\n{names}            _ => None,\n        }}\n    }}\n\n    pub fn write(&self, out: &mut Vec<u8>) {{\n        {write}\n    }}\n{TOP}}}\n\nimpl<'a> messages::wire::Element<'a> for {ty} {{\n    fn element(c: &mut messages::wire::Cursor<'a>) -> Option<Self> {{\n        {read}\n    }}\n}}\n\n",
            Self::docs(doc, "")
        );
        *out += &put(&ty, "self.write(out)", "");
    }

    fn flags(&self, name: &str, doc: &str, bits: &[(u8, String)], out: &mut String) {
        let ty = camel(name);
        let fields: String = bits.iter().map(|(_, b)| format!("    pub {}: bool,\n", ident(b))).collect();
        let known: u64 = bits.iter().fold(0, |m, (b, _)| m | 1 << b);
        let get: String = bits.iter().map(|(b, n)| format!("            {}: bits >> {b} & 1 == 1,\n", ident(n))).collect();
        let set: String = bits.iter().map(|(b, n)| format!(" | u64::from(self.{}) << {b}", ident(n))).collect();
        *out += &format!(
            "{}#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]\npub struct {ty} {{\n{fields}    /// Bits this version does not name, kept.\n    pub unknown: u64,\n}}\n\nimpl {ty} {{\n    pub const KNOWN: u64 = {known:#x};\n\n    pub fn from(bits: u64) -> Self {{\n        Self {{\n{get}            unknown: bits & !Self::KNOWN,\n        }}\n    }}\n\n    pub fn bits(&self) -> u64 {{\n        self.unknown{set}\n    }}\n\n    pub fn write(&self, out: &mut Vec<u8>) {{\n        messages::wire::varint(out, self.bits());\n    }}\n{TOP}}}\n\nimpl<'a> messages::wire::Element<'a> for {ty} {{\n    fn element(c: &mut messages::wire::Cursor<'a>) -> Option<Self> {{\n        c.varint().map(Self::from)\n    }}\n}}\n\n",
            Self::docs(doc, "")
        );
        *out += &put(&ty, "self.write(out)", "");
    }

    fn union(&self, name: &str, doc: &str, variants: &[crate::model::Variant], out: &mut String) {
        let ty = camel(name);
        let cases: String = variants.iter().map(|v| match &v.kind {
            Some(k) => format!("    {}({}),\n", camel(&v.name), self.own(k)),
            None => format!("    {},\n", camel(&v.name)),
        }).collect();
        let limits: String = variants.iter().filter_map(|v| v.limit.map(|l| format!("            {} => Some({l}),\n", v.id))).collect();
        let first = &variants[0];
        let default = match &first.kind {
            Some(_) => format!("Self::{}(Default::default())", camel(&first.name)),
            None => format!("Self::{}", camel(&first.name)),
        };
        let writes: String = variants
            .iter()
            .map(|v| match &v.kind {
                Some(k) => format!("            Self::{}(v) => (\n                {},\n                Box::new(move |out: &mut Vec<u8>| {{ {} }}) as Box<dyn FnOnce(&mut Vec<u8>) + '_>,\n            ),\n", camel(&v.name), v.id, self.put(k, "v", true)),
                None => format!("            Self::{} => ({}, Box::new(|_: &mut Vec<u8>| {{}}) as Box<dyn FnOnce(&mut Vec<u8>) + '_>),\n", camel(&v.name), v.id),
            })
            .collect();
        let takes: String = variants
            .iter()
            .map(|v| match &v.kind {
                Some(k) => format!("            {} => Self::{}({}),\n", v.id, camel(&v.name), self.take(k, true)),
                None => format!("            {} => Self::{},\n", v.id, camel(&v.name)),
            })
            .collect();
        *out += &format!(
            "{}#[derive(Clone, Debug, PartialEq)]\npub enum {ty} {{\n{cases}    /// A variant this version does not know: its tag and its bytes, kept.\n    Unknown(u16, Vec<u8>),\n}}\n\nimpl Default for {ty} {{\n    fn default() -> Self {{\n        {default}\n    }}\n}}\n\nimpl {ty} {{\n    /// Tag, length, the variant's body.\n    pub fn write(&self, out: &mut Vec<u8>) {{\n        let (tag, body) = match self {{\n{writes}            Self::Unknown(tag, bytes) => (*tag, Box::new(move |out: &mut Vec<u8>| out.extend(bytes)) as Box<dyn FnOnce(&mut Vec<u8>) + '_>),\n        }};\n        messages::wire::varint(out, tag.into());\n        messages::wire::sized(out, body);\n    }}\n{TOP}\n    /// How long (ms) an item of the kind `tag` lives (a log's item kinds); None: no limit, or a kind this version does\n    /// not know.\n    pub fn limit(tag: u16) -> Option<u64> {{\n        match tag {{\n{limits}            _ => None,\n        }}\n    }}\n}}\n\nimpl<'a> messages::wire::Element<'a> for {ty} {{\n    fn element(c: &mut messages::wire::Cursor<'a>) -> Option<Self> {{\n        Self::body(c)\n    }}\n\n    fn body(c: &mut messages::wire::Cursor<'a>) -> Option<Self> {{\n        let tag = c.unsigned(0xffff)? as u16;\n        c.nested(|c| Some(match tag {{\n{takes}            tag => Self::Unknown(tag, c.rest().to_vec()),\n        }}))\n    }}\n}}\n\n{}",
            Self::docs(doc, ""),
            put(&ty, "self.write(out)", "")
        );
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

/// A type's `wire::Put` (`put` its nested form, `body` as a container holds it) and `Listed`: what lists and the
/// parts' types compose with.
fn put(ty: &str, nested: &str, fixed: &str) -> String {
    format!("impl messages::wire::Put for {ty} {{\n    {fixed}fn put(&self, out: &mut Vec<u8>) {{\n        {nested}\n    }}\n\n    fn body(&self, out: &mut Vec<u8>) {{\n        self.write(out)\n    }}\n}}\n\nimpl messages::wire::Listed for {ty} {{}}\n\n")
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

    let mut out = format!("// Generated by helper/protocol/codegen from helper/protocol/messages/versions/{}.json: do not edit.\n\npub const VERSION: u32 = {};\n\n", d.version, d.version);
    let mut legacy = String::new();
    if crate::model::bounded(d).is_ok() {
        if let Some((body,envelope))=d.staging().expect("finite upload envelope") {
            out+=&format!("/// Maximum raw upload chunk; metadata is additional.\npub const CALL_BODY_LIMIT: u64 = {body};\n/// Largest encoded upload envelope, including length prefixes.\npub const CALL_BODY_ENVELOPE: u64 = {envelope};\n/// One byte quota for ALL outstanding staged bodies/params, on every method.\npub const STAGING_LIMIT: u64 = CALL_BODY_LIMIT + CALL_BODY_ENVELOPE;\n\n");
        }
    }
    for t in &d.types {
        let target = if live_types.contains(t.name.as_str()) { &mut out } else { &mut legacy };
        match &t.body {
            Body::Message(fields) => g.message(&t.name, &t.doc, fields, target),
            Body::Struct(fields) => g.structure(&t.name, &t.doc, fields, target),
            Body::Enum(width, values) => g.enumeration(&t.name, &t.doc, *width, values, target),
            Body::Flags(bits) => g.flags(&t.name, &t.doc, bits, target),
            Body::Union(variants) => g.union(&t.name, &t.doc, variants, target),
        }
    }
    // Frames: a message per frame with fields (its body), then the frame enums.
    for f in &d.frames {
        if let Content::Fields(fields) = &f.content {
            g.message(&f.name, &f.doc, fields, &mut out);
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
        let key = fields.as_ref().map_or("None".to_string(),|fields|format!("Some(&[{}])",fields.iter().map(|f|format!("\"{}\"",f.name)).collect::<Vec<_>>().join(", ")));
        let declarations = fields.as_ref().map_or(String::new(),|_|format!("    const KEY: Option<&'static [&'static str]> = {key};\n    fn key(params: &Self::Params) -> Option<Vec<u8>> {{ self::key(Self::ID,&params.encoded()) }}\n"));
        if let Some(selected) = fields {
            let params = camel(&m.params);
            let code = if m.marks[4] { format!("super::{params}::decode(bytes)?; Some(bytes.to_vec())") } else {
                let Body::Message(fields) = &d.get(&m.params).unwrap().body else { unreachable!("method params are a message") };
                let mut code = format!("let mut cursor = messages::wire::Cursor::new(bytes); let c = &mut cursor; let mut v = super::{params}::default(); let mut key = Vec::new(); let out = &mut key;\n");
                for f in fields {
                    let selected = selected.iter().any(|field|field.name == f.name);
                    let (write,read) = g.field(f);
                    code += &format!("if c.more() {{ {} {read} {} }}{}\n",if selected { "let mut before = *c;" } else { "" },if selected { "out.extend(before.take(before.left()-c.left()).expect(\"key reader advanced within params\"));" } else { "" },if selected { format!(" else {{ let params = &v; {} }}",write.replace("self.","params.")) } else { String::new() });
                }
                code + "Some(key)"
            };
            keys += &format!("        {} => {{ {code} }},\n",m.id);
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
