//! The behaviour of the parts' types (helper/protocol/codegen `api` writes only their declarations): `Wire` on a type (a
//! message, a struct, flags, a union, an open enum): its writer and its one reader, straight into the type. Per field
//! it names the traits of `messages::wire` (`Put`, `Element`, `Limited`, `Fixed`), which hold each type's form once.
//! Standard library only: the declarations are the generator's, so a reader of their few shapes is enough.
//!
//! `#[wire(...)]`: on a field `default = <expr>` (where reading starts: a field an older writer lacked),
//! `universe = <field or number>` (a ranges field), `max = <bytes>` (a fail-fast bound), `bits = <n>`, `omitted` (a list
//! not written while it and the fields after it are empty), a flag's
//! `bit = <n>`; on a variant `id = <tag>` (and `max`); on a type `fixed` (a struct: fixed-width fields, packed in
//! lists), `flags` (bools by bit, `unknown` the rest), or an open enum's width (`u8`, `u16`) and `<value> = <number>`
//! per name.

use proc_macro::{Delimiter, TokenStream, TokenTree};

type Attrs = Vec<(String, String)>;

/// A field or a variant: its name, its type (a field's) or whether it holds a value (a variant's), its `#[wire]`
/// entries.
struct Member {
    name: String,
    ty: String,
    holds: bool,
    attrs: Attrs,
}

enum Shape {
    Fields(Vec<Member>),
    Variants(Vec<Member>),
    Tuple,
}

struct Item {
    name: String,
    attrs: Attrs,
    shape: Shape,
}

/// Tokens split at the commas outside `<...>` (groups are single tokens).
fn split(tokens: impl IntoIterator<Item = TokenTree>) -> Vec<Vec<TokenTree>> {
    let (mut out, mut depth) = (vec![Vec::new()], 0i32);
    for t in tokens {
        if let TokenTree::Punct(p) = &t {
            match p.as_char() {
                '<' => depth += 1,
                '>' => depth -= 1,
                ',' if depth == 0 => {
                    out.push(Vec::new());
                    continue;
                }
                _ => {}
            }
        }
        out.last_mut().unwrap().push(t);
    }
    out.retain(|part| !part.is_empty());
    out
}

/// The leading `#[...]` attributes' `wire` entries, and the tokens after them.
fn attrs(tokens: &[TokenTree]) -> (Attrs, &[TokenTree]) {
    let (mut out, mut at) = (Attrs::new(), 0);
    while let (Some(TokenTree::Punct(p)), Some(TokenTree::Group(g))) = (tokens.get(at), tokens.get(at + 1)) {
        if p.as_char() != '#' || g.delimiter() != Delimiter::Bracket {
            break;
        }
        let inner: Vec<TokenTree> = g.stream().into_iter().collect();
        if let [TokenTree::Ident(i), TokenTree::Group(args)] = inner.as_slice()
            && i.to_string() == "wire"
        {
            for entry in split(args.stream()) {
                let value: TokenStream = entry.iter().skip(2).cloned().collect();
                out.push((entry[0].to_string(), value.to_string()));
            }
        }
        at += 2;
    }
    (out, &tokens[at..])
}

fn get<'a>(attrs: &'a Attrs, key: &str) -> Option<&'a str> {
    attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// A field (`pub name: type`) or a variant (`Name` or `Name(type)`).
fn member(tokens: Vec<TokenTree>) -> Member {
    let (attrs, rest) = attrs(&tokens);
    let mut rest = rest.iter().filter(|t| t.to_string() != "pub");
    let name = rest.next().expect("a field or variant name").to_string();
    let next = rest.next();
    let holds = matches!(next, Some(TokenTree::Group(_)));
    let ty = rest.cloned().collect::<TokenStream>().to_string();
    Member { name, ty, holds, attrs }
}

fn item(input: TokenStream) -> Item {
    let tokens: Vec<TokenTree> = input.into_iter().collect();
    let (attrs, rest) = attrs(&tokens);
    let keyword = rest.iter().position(|t| matches!(t.to_string().as_str(), "struct" | "enum")).expect("a struct or an enum");
    let name = rest[keyword + 1].to_string();
    let shape = match rest.iter().rev().find_map(|t| if let TokenTree::Group(g) = t { Some(g) } else { None }) {
        Some(g) if g.delimiter() == Delimiter::Parenthesis => Shape::Tuple,
        Some(g) if rest[keyword].to_string() == "enum" => Shape::Variants(split(g.stream()).into_iter().map(member).collect()),
        Some(g) => Shape::Fields(split(g.stream()).into_iter().map(member).collect()),
        None => panic!("{name}: a body"),
    };
    Item { name, attrs, shape }
}

/// A universe: a field of the value `owner` (an earlier unsigned one), or a number.
fn universe(u: &str, owner: &str) -> String {
    if u.bytes().all(|b| b.is_ascii_digit()) { format!("{u}u64") } else { format!("u64::from({owner}.{u})") }
}

/// The `Default` both forms start from: each field's declared default, else its type's.
fn default(ty: &str, fields: &[Member]) -> String {
    let values: String = fields.iter().map(|f| format!("{}: {},", f.name, get(&f.attrs, "default").unwrap_or("Default::default()"))).collect();
    format!("impl Default for {ty} {{ fn default() -> Self {{ Self {{ {values} }} }} }}")
}

fn screaming(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() && i > 0 && !out.ends_with('_') {
            out.push('_');
        }
        out.push(c.to_ascii_uppercase());
    }
    out
}

/// A message's bytes: `messages::wire::Put` at the top level is the body, nested sized; a union's: tag, size, body.
#[proc_macro_derive(Wire, attributes(wire))]
pub fn wire(input: TokenStream) -> TokenStream {
    let Item { name, attrs, shape } = item(input);
    let w = "messages::wire";
    let (code, put) = match shape {
        Shape::Fields(fields) if get(&attrs, "fixed").is_some() => {
            let puts: String = fields.iter().map(|f| format!("{w}::Fixed::fixed(&self.{}, out);", f.name)).collect();
            let takes: String = fields.iter().map(|f| format!("if c.more() {{ v.{} = {w}::Fixed::take(c)?; }}", f.name)).collect();
            let size: String = fields.iter().map(|f| format!(" + <{} as {w}::Fixed>::WIDTH", f.ty)).collect();
            let code = format!("{} impl {name} {{
                pub const SIZE: usize = 0{size};
                pub fn write(&self, out: &mut Vec<u8>) {{ {puts} }}
                pub fn encoded(&self) -> Vec<u8> {{ let mut out = Vec::new(); self.write(&mut out); out }}
                pub fn decode(bytes: &[u8]) -> Option<Self> {{ <Self as {w}::Element>::body(&mut {w}::Cursor::new(bytes)) }}
            }}
            impl<'a> {w}::Element<'a> for {name} {{
                const FIXED: Option<usize> = Some(Self::SIZE);
                fn element(c: &mut {w}::Cursor<'a>) -> Option<Self> {{ c.nested(Self::body) }}
                fn body(c: &mut {w}::Cursor<'a>) -> Option<Self> {{ let mut v = Self::default(); {takes} Some(v) }}
            }}", default(&name, &fields));
            (code, format!("const FIXED: Option<usize> = Some(Self::SIZE); fn put(&self, out: &mut Vec<u8>) {{ {w}::sized(out, |out| self.write(out)) }} fn body(&self, out: &mut Vec<u8>) {{ self.write(out) }}"))
        }
        Shape::Fields(fields) if get(&attrs, "flags").is_some() => {
            let bits: Vec<(&str, &str)> = fields.iter().filter_map(|f| Some((f.name.as_str(), get(&f.attrs, "bit")?))).collect();
            let known: String = bits.iter().map(|(_, b)| format!(" | 1 << {b}")).collect();
            let get_: String = bits.iter().map(|(n, b)| format!("{n}: bits >> {b} & 1 == 1,")).collect();
            let set: String = bits.iter().map(|(n, b)| format!(" | u64::from(self.{n}) << {b}")).collect();
            let code = format!("impl {name} {{
                pub const KNOWN: u64 = 0{known};
                pub fn from(bits: u64) -> Self {{ Self {{ {get_} unknown: bits & !Self::KNOWN }} }}
                pub fn bits(&self) -> u64 {{ self.unknown{set} }}
                pub fn write(&self, out: &mut Vec<u8>) {{ {w}::varint(out, self.bits()); }}
                pub fn encoded(&self) -> Vec<u8> {{ let mut out = Vec::new(); self.write(&mut out); out }}
                pub fn decode(bytes: &[u8]) -> Option<Self> {{ <Self as {w}::Element>::body(&mut {w}::Cursor::new(bytes)) }}
            }}
            impl<'a> {w}::Element<'a> for {name} {{ fn element(c: &mut {w}::Cursor<'a>) -> Option<Self> {{ c.varint().map(Self::from) }} }}");
            (code, "fn put(&self, out: &mut Vec<u8>) { self.write(out) }".into())
        }
        Shape::Fields(fields) => {
            let mut puts = String::new();
            for (at, f) in fields.iter().enumerate() {
                let put = match get(&f.attrs, "universe") {
                    Some(u) => format!("messages::ranges::write(out, &self.{}, {});", f.name, universe(u, "self")),
                    None => format!("{w}::Put::put(&self.{}, out);", f.name),
                };
                if get(&f.attrs, "omitted").is_some() {
                    let held = fields[at..].iter().map(|f| format!("!self.{}.is_empty()", f.name)).collect::<Vec<_>>().join("||");
                    puts += &format!("if {held} {{ {put} }}");
                } else {
                    puts += &put;
                }
            }
            let takes: String = fields.iter().map(|f| {
                let take = match (get(&f.attrs, "universe"), get(&f.attrs, "max")) {
                    (Some(u), _) => format!("messages::ranges::take(c, {})?", universe(u, "v")),
                    (_, Some(max)) => format!("{w}::Limited::limited(c, {max})?"),
                    _ => format!("{w}::Element::element(c)?"),
                };
                let bits = get(&f.attrs, "bits").map(|b| format!("(u64::from(v.{}) >> {b} == 0).then_some(())?;", f.name)).unwrap_or_default();
                format!("if c.more() {{ v.{} = {take}; {bits} }}", f.name)
            }).collect();
            let code = format!("{} impl {name} {{
                /// Its body, as a container holds it.
                pub fn write(&self, out: &mut Vec<u8>) {{ {puts} }}
                pub fn encoded(&self) -> Vec<u8> {{ let mut out = Vec::new(); self.write(&mut out); out }}
                pub fn decode(bytes: &[u8]) -> Option<Self> {{ <Self as {w}::Element>::body(&mut {w}::Cursor::new(bytes)) }}
            }}
            impl<'a> {w}::Element<'a> for {name} {{
                fn element(c: &mut {w}::Cursor<'a>) -> Option<Self> {{ c.nested(Self::body) }}
                #[allow(unused_mut, unused_variables)]
                fn body(c: &mut {w}::Cursor<'a>) -> Option<Self> {{ let mut v = Self::default(); {takes} Some(v) }}
            }}", default(&name, &fields));
            (code, format!("fn put(&self, out: &mut Vec<u8>) {{ {w}::sized(out, |out| self.write(out)) }} fn body(&self, out: &mut Vec<u8>) {{ self.write(out) }}"))
        }
        Shape::Variants(variants) => {
            let first = &variants[0];
            let writes: String = variants.iter().map(|v| match (v.name.as_str(), v.holds) {
                ("Unknown", _) => format!("Self::Unknown(tag, bytes) => {{ {w}::varint(out, u64::from(*tag)); {w}::sized(out, |out| out.extend(bytes)) }}"),
                (n, true) => format!("Self::{n}(v) => {{ {w}::varint(out, {}); {w}::sized(out, |out| {w}::Put::body(v, out)) }}", get(&v.attrs, "id").unwrap()),
                (n, false) => format!("Self::{n} => {{ {w}::varint(out, {}); {w}::sized(out, |_| {{}}) }}", get(&v.attrs, "id").unwrap()),
            }).collect();
            let takes: String = variants.iter().filter(|v| v.name != "Unknown").map(|v| {
                let id = get(&v.attrs, "id").unwrap();
                match (v.holds, get(&v.attrs, "max")) {
                    (true, Some(max)) => format!("{id} => Self::{}({w}::Limited::limited(c, {max})?),", v.name),
                    (true, None) => format!("{id} => Self::{}({w}::Element::body(c)?),", v.name),
                    (false, _) => format!("{id} => Self::{},", v.name),
                }
            }).collect();
            let code = format!("impl Default for {name} {{ fn default() -> Self {{ Self::{}{} }} }}
                impl {name} {{
                    /// Tag, length, the variant's body.
                    pub fn write(&self, out: &mut Vec<u8>) {{ match self {{ {writes} }} }}
                    pub fn encoded(&self) -> Vec<u8> {{ let mut out = Vec::new(); self.write(&mut out); out }}
                    pub fn decode(bytes: &[u8]) -> Option<Self> {{ <Self as {w}::Element>::body(&mut {w}::Cursor::new(bytes)) }}
                }}
                impl<'a> {w}::Element<'a> for {name} {{
                    fn element(c: &mut {w}::Cursor<'a>) -> Option<Self> {{ Self::body(c) }}
                    fn body(c: &mut {w}::Cursor<'a>) -> Option<Self> {{
                        let tag = c.unsigned(0xffff)? as u16;
                        c.nested(|c| Some(match tag {{ {takes} tag => Self::Unknown(tag, c.rest().to_vec()) }}))
                    }}
                }}", first.name, if first.holds { "(Default::default())" } else { "" });
            (code, "fn put(&self, out: &mut Vec<u8>) { self.write(out) }".into())
        }
        Shape::Tuple => {
            let values: Vec<_> = attrs.iter().filter(|(_, v)| !v.is_empty()).collect();
            let consts: String = values.iter().map(|(k, v)| format!("pub const {}: {name} = {name}({v});", screaming(k))).collect();
            let names: String = values.iter().map(|(k, v)| format!("{v} => Some(\"{k}\"),")).collect();
            let (write, read, width) = if attrs.iter().any(|(k, v)| k == "u8" && v.is_empty()) {
                ("out.push(self.0 as u8);", "c.byte().map(|b| Self(b.into()))", "u8")
            } else {
                ("messages::wire::varint(out, self.0.into());", "c.unsigned(0xffff).map(|n| Self(n as u16))", "u16")
            };
            let code = format!("impl {name} {{ {consts}
                pub fn from(number: u16) -> Self {{ Self(number) }}
                pub fn number(self) -> u16 {{ self.0 }}
                /// Its name in the definitions; None for a number this version does not name.
                pub fn name(self) -> Option<&'static str> {{ match self.0 {{ {names} _ => None }} }}
                pub fn write(&self, out: &mut Vec<u8>) {{ {write} }}
                pub fn encoded(&self) -> Vec<u8> {{ let mut out = Vec::new(); self.write(&mut out); out }}
                pub fn decode(bytes: &[u8]) -> Option<Self> {{ <Self as {w}::Element>::body(&mut {w}::Cursor::new(bytes)) }}
            }}
            impl<'a> {w}::Element<'a> for {name} {{ fn element(c: &mut {w}::Cursor<'a>) -> Option<Self> {{ {read} }} }}
            impl {w}::Fixed for {name} {{
                const WIDTH: usize = size_of::<{width}>();
                fn fixed(&self, out: &mut Vec<u8>) {{ {w}::Fixed::fixed(&(self.0 as {width}), out) }}
                fn take(c: &mut {w}::Cursor<'_>) -> Option<Self> {{ <{width} as {w}::Fixed>::take(c).map(|n| Self(n.into())) }}
            }}");
            (code, "fn put(&self, out: &mut Vec<u8>) { self.write(out) }".into())
        }
    };
    format!("{code} impl {w}::Put for {name} {{ {put} }} impl {w}::Listed for {name} {{}}").parse().unwrap()
}
