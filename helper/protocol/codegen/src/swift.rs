//! The Swift of a parts' version (`api::swift`), over `helper/protocol/swift/Sources/DispatchWire/Wire.swift`: per type its
//! owned form inside `<namespace>` (a caseless enum declared there), its writer and its one reader (`WireElement`,
//! straight into the owned form); the same bytes as the Rust side. Standard library types are written `Swift.X`, so
//! no type name can shadow them; keywords are escaped.

use crate::model::{Body, Definitions, Field, Kind, Literal, Scalar, Universe, Variant, Width, camel, lower};

const KEYWORDS: [&str; 46] = [
    "associatedtype", "class", "deinit", "enum", "extension", "fileprivate", "func", "import", "init", "inout",
    "internal", "let", "open", "operator", "private", "precedencegroup", "protocol", "public", "rethrows", "static",
    "struct", "subscript", "typealias", "var", "break", "case", "catch", "continue", "default", "defer", "do", "else",
    "fallthrough", "for", "guard", "if", "in", "repeat", "return", "throw", "switch", "where", "while", "as", "is", "try",
];
const WORDS: [&str; 8] = ["nil", "true", "false", "self", "super", "throws", "any", "await"];

/// A Swift identifier for a definition name (lowerCamel, escaped when a keyword).
pub fn ident(name: &str) -> String {
    let n = lower(name);
    if KEYWORDS.contains(&n.as_str()) || WORDS.contains(&n.as_str()) { format!("`{n}`") } else { n }
}

fn scalar(s: Scalar) -> &'static str {
    match s {
        Scalar::U8 => "Swift.UInt8",
        Scalar::U16 => "Swift.UInt16",
        Scalar::U32 => "Swift.UInt32",
        Scalar::Object => "Swift.UInt32",
        Scalar::U64 => "Swift.UInt64",
        Scalar::I32 => "Swift.Int32",
        Scalar::I64 => "Swift.Int64",
        Scalar::F64 => "Swift.Double",
        Scalar::Bool => "Swift.Bool",
        Scalar::String => "Swift.String",
        Scalar::Bytes => "[Swift.UInt8]",
        Scalar::Value => "WireValue",
        Scalar::Ranges => "[WireRun]",
    }
}

/// A string as a Swift literal.
fn quoted(text: &str) -> String {
    let body: String = text.chars().map(|c| match c {
        '"' => "\\\"".to_string(),
        '\\' => "\\\\".to_string(),
        '\n' => "\\n".to_string(),
        c if (c as u32) < 0x20 => format!("\\u{{{:x}}}", c as u32),
        c => c.to_string(),
    }).collect();
    format!("\"{body}\"")
}

pub(crate) struct Gen<'d> {
    d: &'d Definitions,
    ns: &'d str,
}

impl<'d> Gen<'d> {
    pub(crate) fn new(d: &'d Definitions, ns: &'d str) -> Self {
        Gen { d, ns }
    }

    /// One type, inside the namespace.
    pub(crate) fn type_def(&self, t: &crate::model::Type, out: &mut String) {
        match &t.body {
            Body::Message(fields) => self.message(&t.name, &t.doc, fields, out),
            Body::Struct(fields) => self.structure(&t.name, &t.doc, fields, out),
            Body::Enum(width, values) => self.enumeration(&t.name, &t.doc, *width, values, out),
            Body::Flags(bits) => self.flags(&t.name, &t.doc, bits, out),
            Body::Union(variants) => self.union(&t.name, &t.doc, variants, out),
        }
    }

    /// Every type, inside the namespace.
    pub(crate) fn types(&self) -> String {
        let mut out = String::new();
        for t in &self.d.types {
            self.type_def(t, &mut out);
        }
        out
    }

    fn body(&self, name: &str) -> &Body {
        &self.d.get(name).unwrap().body
    }

    /// The owned type of `k` (written from anywhere: qualified by the namespace).
    pub(crate) fn own(&self, k: &Kind) -> String {
        match k {
            Kind::Bounded(k, _) => self.own(k),
            Kind::Scalar(s) => scalar(*s).into(),
            Kind::Named(n) => format!("{}.{}", self.ns, camel(n)),
            Kind::Optional(k) => format!("{}?", self.own(k)),
            Kind::List(k) => format!("[{}]", self.own(k)),
        }
    }

    fn default(&self, k: &Kind) -> String {
        match k {
            Kind::Bounded(k, _) => self.default(k),
            Kind::Scalar(Scalar::Bool) => "false".into(),
            Kind::Scalar(Scalar::String) => "\"\"".into(),
            Kind::Scalar(Scalar::Bytes | Scalar::Ranges) => "[]".into(),
            Kind::Scalar(Scalar::Value) => ".null".into(),
            Kind::Scalar(_) => "0".into(),
            Kind::Named(n) => match self.body(n) {
                Body::Enum(..) => format!("{}(rawValue: 0)", self.own(k)),
                Body::Union(variants) => {
                    let v = &variants[0];
                    let ty = self.own(k);
                    v.kind.as_ref().map_or(format!("{ty}.{}", ident(&v.name)), |k| format!("{ty}.{}({})", ident(&v.name), self.default(k)))
                }
                _ => format!("{}()", self.own(k)),
            },
            Kind::Optional(_) => "nil".into(),
            Kind::List(_) => "[]".into(),
        }
    }

    pub(crate) fn put(&self, k: &Kind, e: &str, body: bool) -> String {
        match k {
            Kind::Bounded(k, _) => self.put(k, e, body),
            Kind::Scalar(s) => match s {
                Scalar::U8 | Scalar::U16 | Scalar::U32 | Scalar::Object | Scalar::U64 => format!("w.varint(Swift.UInt64({e}))"),
                Scalar::I32 | Scalar::I64 => format!("w.signed(Swift.Int64({e}))"),
                Scalar::F64 => format!("w.float({e})"),
                Scalar::Bool => format!("w.boolean({e})"),
                Scalar::String => format!("w.text({e})"),
                Scalar::Bytes => format!("w.bytes({e})"),
                Scalar::Value => format!("{e}.write(&w)"),
                Scalar::Ranges => unreachable!("a ranges field is written with its universe (message)"),
            },
            Kind::Named(n) => match self.body(n) {
                Body::Message(_) | Body::Struct(_) if !body => format!("w.sized {{ {e}.write(&$0) }}"),
                _ => format!("{e}.write(&w)"),
            },
            Kind::Optional(k) => format!("w.optional({e}) {{ w, v in {} }}", self.put(k, "v", false)),
            Kind::List(k) => match &**k {
                Kind::Named(n) if matches!(self.body(n), Body::Struct(_)) => format!("w.structs({e}, {}.size) {{ w, v in v.write(&w) }}", self.own(k)),
                k => format!("w.list({e}) {{ w, v in {} }}", self.put(k, "v", false)),
            },
        }
    }

    /// An owned value of kind `k` read at `c` (nil when it does not read): its nested form, or (`body`) as a
    /// container or a union holds it; `max`: the byte bound of its string/bytes leaves.
    fn read(&self, k: &Kind, max: Option<u64>, body: bool) -> String {
        let bound = max.map(|m| m.to_string()).unwrap_or_default();
        match k {
            Kind::Bounded(k, b) => self.read(k, Some(b.bytes), body),
            Kind::Scalar(Scalar::String) => format!("c.text({bound})"),
            Kind::Scalar(Scalar::Bytes) => format!("c.data({bound})"),
            Kind::Scalar(Scalar::Ranges) => unreachable!("a ranges field is read with its universe (message)"),
            Kind::Scalar(s) => format!("{}.element(&c)", scalar(*s)),
            Kind::Named(n) => format!("{}.{}.{}(&c)", self.ns, camel(n), if body { "body" } else { "element" }),
            Kind::Optional(k) => format!("c.option {{ c in {} }}", self.read(k, max, false)),
            Kind::List(k) => match &**k {
                Kind::Named(n) if matches!(self.body(n), Body::Struct(_)) => format!("c.structs {{ c in {}.{}.body(&c) }}", self.ns, camel(n)),
                k => format!("c.list {{ c in {} }}", self.read(k, max, false)),
            },
        }
    }

    fn docs(text: &str, indent: &str) -> String {
        if text.is_empty() { String::new() } else { text.split('\n').map(|l| format!("{indent}/// {l}\n")).collect() }
    }

    /// A field's default: declared, or its type's.
    fn field_default(&self, f: &Field) -> String {
        match (&f.default, f.kind.plain()) {
            (None | Some(Literal::Empty), _) => self.default(&f.kind),
            (Some(Literal::Int(n)), Kind::Named(t)) => format!("{}.{}(bits: {n})", self.ns, camel(t)),
            (Some(Literal::Int(n)), _) => n.to_string(),
            (Some(Literal::Bool(b)), _) => b.to_string(),
            (Some(Literal::Text(t)), Kind::Named(e)) => format!("{}.{}.{}", self.ns, camel(e), ident(t)),
            (Some(Literal::Text(t)), _) => quoted(t),
        }
    }

    /// A message's field written, and read (into `x`, then `v`): a ranges field with its universe, a field of a few
    /// bits checked against them.
    fn field(&self, f: &Field) -> (String, String) {
        self.field_as(f, &format!("self.{}", ident(&f.name)))
    }

    fn field_as(&self, f: &Field, value: &str) -> (String, String) {
        let universe = |owner: &str| match &f.universe {
            Some(Universe::Count(n)) => n.to_string(),
            Some(Universe::Field(u)) => format!("Swift.UInt64({owner}.{})", ident(u)),
            None => unreachable!(),
        };
        if f.kind == Kind::Scalar(Scalar::Ranges) {
            return (format!("w.ranges({value}, {})", universe("self")), format!("(WireRanges.read(&c, {}))", universe("v")));
        }
        let bits = f.bits.map(|b| format!(", Swift.UInt64(x) >> {b} == 0")).unwrap_or_default();
        (self.put(&f.kind, value, false), format!("({}){bits}", self.read(&f.kind, None, false)))
    }

    /// Whether `k` can be read directly via `c.field(&v.x)` (`WireElement.element`).
    fn is_wire_element(k: &Kind) -> bool {
        matches!(
            k,
            Kind::Named(_)
                | Kind::Scalar(
                    Scalar::U8
                        | Scalar::U16
                        | Scalar::U32
                        | Scalar::Object
                        | Scalar::U64
                        | Scalar::I32
                        | Scalar::I64
                        | Scalar::F64
                        | Scalar::Bool
                        | Scalar::Value
                )
        )
    }

    /// One statement inside `body(_:)` reading `f` into `v.<name>`.
    fn field_take(&self, f: &Field) -> String {
        let name = ident(&f.name);
        if f.kind == Kind::Scalar(Scalar::Ranges) {
            let u = match &f.universe {
                Some(Universe::Count(n)) => n.to_string(),
                Some(Universe::Field(u)) => format!("Swift.UInt64(v.{})", ident(u)),
                None => unreachable!(),
            };
            return format!("            guard c.field(&v.{name}, {{ WireRanges.read(&$0, {u}) }}) else {{ return nil }}\n");
        }
        if let Some(b) = f.bits {
            let read = self.read(&f.kind, None, false);
            return format!("            guard c.field(&v.{name}, {{ c in {read}.flatMap {{ Swift.UInt64($0) >> {b} == 0 ? $0 : nil }} }}) else {{ return nil }}\n");
        }
        if Self::is_wire_element(&f.kind) {
            format!("            guard c.field(&v.{name}) else {{ return nil }}\n")
        } else {
            let read = self.read(&f.kind, None, false);
            format!("            guard c.field(&v.{name}, {{ c in {read} }}) else {{ return nil }}\n")
        }
    }

    fn message(&self, name: &str, doc: &str, fields: &[Field], out: &mut String) {
        let ty = camel(name);
        let vars: String = fields.iter().map(|f| format!("{}        public var {}: {}\n", Self::docs(&f.doc, "        "), ident(&f.name), self.own(&f.kind))).collect();
        let params: Vec<String> = fields.iter().map(|f| format!("{}: {} = {}", ident(&f.name), self.own(&f.kind), self.field_default(f))).collect();
        let sets: String = fields.iter().map(|f| format!("            self.{0} = {0}\n", ident(&f.name))).collect();
        let mut puts = String::new();
        for (at, f) in fields.iter().enumerate() {
            let put = self.field(f).0;
            if f.omitted {
                let held = fields[at..].iter().map(|f| format!("!self.{}.isEmpty", ident(&f.name))).collect::<Vec<_>>().join(" || ");
                puts += &format!("            if {held} {{ {put} }}\n");
            } else {
                puts += &format!("            {put}\n");
            }
        }
        let takes: String = fields.iter().map(|f| self.field_take(f)).collect();
        let var = if fields.is_empty() { "let" } else { "var" };
        *out += &format!(
            "{}    public struct {ty}: Hashable, Sendable, WireNested, WireWritable {{\n{vars}\n        public init({}) {{\n{sets}        }}\n\n        /// Its body, as a container holds it.\n        public func write(_ w: inout WireWriter) {{\n{puts}        }}\n\n        public static func body(_ c: inout WireCursor) -> {ty}? {{\n            {var} v = {ty}()\n{takes}            return v\n        }}\n    }}\n\n",
            Self::docs(doc, "    "),
            params.join(", ")
        );
    }

    fn structure(&self, name: &str, doc: &str, fields: &[Field], out: &mut String) {
        let ty = camel(name);
        let mut size = 0;
        let (mut puts, mut takes) = (String::new(), String::new());
        for f in fields {
            let n = ident(&f.name);
            let (w, take) = self.fixed(&f.kind);
            let put = match &f.kind {
                Kind::Scalar(Scalar::U8) => format!("w.out.append(self.{n})"),
                Kind::Scalar(Scalar::Bool) => format!("w.out.append(self.{n} ? 1 : 0)"),
                Kind::Scalar(Scalar::F64) => format!("w.fixed64(self.{n}.bitPattern)"),
                Kind::Scalar(Scalar::I32) => format!("w.fixed32(Swift.UInt32(bitPattern: self.{n}))"),
                Kind::Scalar(Scalar::I64) => format!("w.fixed64(Swift.UInt64(bitPattern: self.{n}))"),
                Kind::Scalar(_) => format!("w.fixed{}(self.{n})", w * 8),
                Kind::Named(_) if w == 1 => format!("w.out.append(Swift.UInt8(truncatingIfNeeded: self.{n}.rawValue))"),
                Kind::Named(_) => format!("w.fixed16(self.{n}.rawValue)"),
                _ => unreachable!(),
            };
            size += w;
            puts += &format!("            {put}\n");
            takes += &format!("            guard c.field(&v.{n}, {{ c in {take} }}) else {{ return nil }}\n");
        }
        let vars: String = fields.iter().map(|f| format!("        public var {}: {}\n", ident(&f.name), self.own(&f.kind))).collect();
        let params: Vec<String> = fields.iter().map(|f| format!("{}: {} = {}", ident(&f.name), self.own(&f.kind), self.field_default(f))).collect();
        let sets: String = fields.iter().map(|f| format!("            self.{0} = {0}\n", ident(&f.name))).collect();
        *out += &format!(
            "{}    public struct {ty}: Hashable, Sendable, WireStruct, WireWritable {{\n{vars}\n        public static let size = {size}\n\n        public init({}) {{\n{sets}        }}\n\n        public func write(_ w: inout WireWriter) {{\n{puts}        }}\n\n        public static func body(_ c: inout WireCursor) -> {ty}? {{\n            var v = {ty}()\n{takes}            return v\n        }}\n    }}\n\n",
            Self::docs(doc, "    "),
            params.join(", ")
        );
    }

    fn fixed(&self, k: &Kind) -> (usize, String) {
        match k {
            Kind::Scalar(Scalar::U8) => (1, "c.byte()".into()),
            Kind::Scalar(Scalar::Bool) => (1, "c.boolean()".into()),
            Kind::Scalar(Scalar::F64) => (8, "c.float()".into()),
            Kind::Scalar(s @ (Scalar::I32 | Scalar::I64)) => (s.width().unwrap(), format!("c.fixed{}().map({}.init(bitPattern:))", s.width().unwrap() * 8, scalar(*s))),
            Kind::Scalar(s) => (s.width().unwrap(), format!("c.fixed{}()", s.width().unwrap() * 8)),
            Kind::Named(n) => match self.body(n) {
                Body::Enum(Width::U8, _) => (1, format!("c.byte().map {{ {}(rawValue: Swift.UInt16($0)) }}", self.own(k))),
                _ => (2, format!("c.fixed16().map {{ {}(rawValue: $0) }}", self.own(k))),
            },
            _ => unreachable!(),
        }
    }

    fn enumeration(&self, name: &str, doc: &str, width: Width, values: &[(u16, String)], out: &mut String) {
        let ty = camel(name);
        let consts: String = values.iter().map(|(n, v)| format!("        public static let {} = {ty}(rawValue: {n})\n", ident(v))).collect();
        let names: String = values.iter().map(|(n, v)| format!("            case {n}: \"{v}\"\n")).collect();
        let proto = match width {
            Width::U8 => "WireEnumU8",
            Width::U16 => "WireEnumU16",
        };
        *out += &format!(
            "{}    /// Open: a number this version does not name is kept.\n    public struct {ty}: Hashable, Sendable, {proto} {{\n        public var rawValue: Swift.UInt16\n\n        public init(rawValue: Swift.UInt16) {{\n            self.rawValue = rawValue\n        }}\n\n{consts}\n        /// Its name in the definitions; nil for a number this version does not name.\n        public var name: Swift.String? {{\n            switch rawValue {{\n{names}            default: nil\n            }}\n        }}\n    }}\n\n",
            Self::docs(doc, "    ")
        );
    }

    fn flags(&self, name: &str, doc: &str, bits: &[(u8, String)], out: &mut String) {
        let ty = camel(name);
        let vars: String = bits.iter().map(|(_, b)| format!("        public var {}: Swift.Bool\n", ident(b))).collect();
        let params: Vec<String> = bits.iter().map(|(_, b)| format!("{}: Swift.Bool = false", ident(b))).chain(["unknown: Swift.UInt64 = 0".to_string()]).collect();
        let sets: String = bits.iter().map(|(_, b)| format!("            self.{0} = {0}\n", ident(b))).collect();
        let known: u64 = bits.iter().fold(0, |m, (b, _)| m | 1 << b);
        let get: String = bits.iter().map(|(b, n)| format!("            {} = bits >> {b} & 1 == 1\n", ident(n))).collect();
        let set: String = bits.iter().map(|(b, n)| format!(" | ({} ? 1 << {b} : 0)", ident(n))).collect();
        *out += &format!(
            "{}    public struct {ty}: Hashable, Sendable, WireFlags {{\n{vars}        /// Bits this version does not name, kept.\n        public var unknown: Swift.UInt64\n\n        public static let known: Swift.UInt64 = {known:#x}\n\n        public init({}) {{\n{sets}            self.unknown = unknown\n        }}\n\n        public init(bits: Swift.UInt64) {{\n            self.init()\n{get}            unknown = bits & ~Self.known\n        }}\n\n        public var bits: Swift.UInt64 {{\n            unknown{set}\n        }}\n    }}\n\n",
            Self::docs(doc, "    "),
            params.join(", ")
        );
    }

    fn union(&self, name: &str, doc: &str, variants: &[Variant], out: &mut String) {
        let ty = camel(name);
        let cases: String = variants.iter().map(|v| match &v.kind {
            Some(k) => format!("        case {}({})\n", ident(&v.name), self.own(k)),
            None => format!("        case {}\n", ident(&v.name)),
        }).collect();
        let writes: String = variants.iter().map(|v| match &v.kind {
            Some(k) => format!("            case .{}(let v):\n                w.varint({})\n                w.sized {{ w in {} }}\n", ident(&v.name), v.id, self.put(k, "v", true)),
            None => format!("            case .{}:\n                w.varint({})\n                w.sized {{ _ in }}\n", ident(&v.name), v.id),
        }).collect();
        let takes: String = variants.iter().map(|v| match &v.kind {
            Some(k) => format!("                case {}: {}.map {{ {ty}.{}($0) }}\n", v.id, self.read(k, None, true), ident(&v.name)),
            None => format!("                case {}: {ty}.{}\n", v.id, ident(&v.name)),
        }).collect();
        *out += &format!(
            "{}    public enum {ty}: Hashable, Sendable, WireElement, WireWritable {{\n{cases}        /// A variant this version does not know: its tag and its bytes, kept.\n        case unknown(Swift.UInt16, [Swift.UInt8])\n\n        /// Tag, length, the variant's body.\n        public func write(_ w: inout WireWriter) {{\n            switch self {{\n{writes}            case .unknown(let tag, let bytes):\n                w.varint(Swift.UInt64(tag))\n                w.sized {{ $0.out.append(contentsOf: bytes) }}\n            }}\n        }}\n\n        public static func element(_ c: inout WireCursor) -> {ty}? {{\n            guard let tag = c.unsigned(0xffff) else {{ return nil }}\n            return c.nested {{ (c: inout WireCursor) -> {ty}? in\n                switch tag {{\n{takes}                default: {ty}.unknown(Swift.UInt16(tag), Swift.Array(c.rest()))\n                }}\n            }}\n        }}\n    }}\n\n",
            Self::docs(doc, "    ")
        );
    }

    /// An owned value of kind `k` from `e`, a container's bytes (nil when they do not read).
    pub(crate) fn decode(&self, k: &Kind, e: &str) -> String {
        format!("WireCursor.decode({e}) {{ c in {} }}", self.read(k, None, true))
    }
}
