//! The values a hop changes, found from the schema, including wrappers, unions and recursive records: object
//! references by their type (renumbered per link), clock readings by their fields' `clock` mark (spec: time is relative
//! to the protocol's start, so a relayed one is shifted onto the next connection's clock).
use crate::{api::Api, model::{Body, Definitions, Field, Kind, Scalar, camel}};

/// What a walk changes and the value it hands its change.
#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Objects,
    Clocks,
}

impl Mark {
    fn name(self) -> &'static str { if self == Mark::Objects { "objects" } else { "clocks" } }
    fn value(self) -> &'static str { if self == Mark::Objects { "u32" } else { "i64" } }
    fn what(self) -> &'static str { if self == Mark::Objects { "object reference" } else { "clock reading" } }

    /// Whether this field holds what the walk changes, itself (a clock field) or within its type.
    fn field(self, d: &Definitions, f: &Field) -> bool {
        (self == Mark::Clocks && f.clock) || self.contains(d, &f.kind)
    }

    fn contains(self, d: &Definitions, kind: &Kind) -> bool {
        fn visit(m: Mark, d: &Definitions, k: &Kind, seen: &mut Vec<String>) -> bool {
            match k {
                Kind::Scalar(Scalar::Object) => m == Mark::Objects,
                Kind::Optional(k) | Kind::List(k) | Kind::Bounded(k, _) => visit(m, d, k, seen),
                Kind::Named(n) if !seen.contains(n) => {
                    seen.push(n.clone());
                    match &d.get(n).unwrap().body {
                        Body::Message(f) | Body::Struct(f) => f.iter().any(|f| (m == Mark::Clocks && f.clock) || visit(m, d, &f.kind, seen)),
                        Body::Union(v) => v.iter().filter_map(|v| v.kind.as_ref()).any(|k| visit(m, d, k, seen)),
                        _ => false,
                    }
                }
                _ => false,
            }
        }
        visit(self, d, kind, &mut Vec::new())
    }

    /// A scalar changed in place: `read` gives its value, the statement writes the changed one. A clock goes through
    /// i64 and back into its own range (an unsigned one cannot say "before the start": the earliest it can say).
    fn scalar(self, s: Scalar, read: &str, write: &dyn Fn(&str) -> String) -> String {
        match (self, s) {
            (Mark::Objects, Scalar::Object) => write(&format!("change({read})")),
            (Mark::Clocks, Scalar::U8 | Scalar::U16 | Scalar::U32 | Scalar::U64 | Scalar::I32 | Scalar::I64) => {
                let native = s.name();
                let low = if matches!(s, Scalar::I32 | Scalar::I64) { format!("{native}::MIN as i64") } else { "0".into() };
                let high = if s == Scalar::U64 { "i64::MAX".into() } else { format!("{native}::MAX as i64") };
                write(&format!("{native}::try_from(change(i64::try_from({read}).ok()?).clamp({low}, {high})).unwrap()"))
            }
            (m, other) => unreachable!("{} walks change no {other:?}", m.name()),
        }
    }
}

/// Statements consuming one declared value from c and writing it to out, with message bodies already unsized;
/// `clock`: the value is a clock field's.
fn walk(m: Mark, d: &Definitions, k: &Kind, body: bool, clock: bool) -> String {
    match k {
        Kind::Scalar(s @ (Scalar::I32 | Scalar::I64)) if clock => m.scalar(*s, &format!("c.signed({0}::MIN.into(), {0}::MAX.into())? as {0}", s.name()), &|v| format!("messages::wire::signed(&mut out, i64::from({v}));")),
        Kind::Scalar(s) if clock || *s == Scalar::Object => m.scalar(*s, &format!("c.unsigned({}::MAX.into())? as {}", s.native().name(), s.native().name()), &|v| format!("messages::wire::varint(&mut out, u64::from({v}));")),
        Kind::Bounded(k, _) => walk(m, d, k, body, clock),
        Kind::Optional(k) => format!("let present = c.boolean()?; messages::wire::boolean(&mut out, present); if present {{ {} }}", walk(m, d, k, false, clock)),
        Kind::List(k) => {
            let one = match k.as_ref() {
                Kind::Named(n) if matches!(d.get(n).unwrap().body, Body::Struct(_)) => format!("let size = usize::try_from(c.varint()?).ok()?; messages::wire::varint(&mut out, size as u64); for _ in 0..count {{ out.extend({}::{}_mut(c.take(size)?, change)?); }}", camel(n), m.name()),
                _ => format!("for _ in 0..count {{ {} }}", walk(m, d, k, false, clock)),
            };
            format!("let count = c.items()?; messages::wire::varint(&mut out, count as u64); {one}")
        }
        Kind::Named(n) => {
            let (ty, name) = (camel(n), m.name());
            match (&d.get(n).unwrap().body, body) {
                (Body::Message(_) | Body::Struct(_), false) => format!("let mapped = {ty}::{name}_mut(c.bytes()?, change)?; messages::wire::bytes(&mut out, &mapped);"),
                (Body::Union(_), _) => format!("let at = bytes.len() - c.left(); let _ = <{ty} as messages::wire::Element>::element(&mut c)?; out.extend({ty}::{name}_mut(&bytes[at..bytes.len() - c.left()], change)?);"),
                _ => format!("out.extend({ty}::{name}_mut(c.rest(), change)?);"),
            }
        }
        _ => unreachable!("only shapes holding what is walked are walked"),
    }
}

/// Whether a value of `kind` always holds an object reference (an absent one is not "none": its default would name
/// object 0): one itself, or a message or struct with such a field, or a union all of whose variants hold one. A list
/// or an optional may hold none.
fn requires(d: &Definitions, kind: &Kind) -> bool {
    fn visit(d: &Definitions, k: &Kind, seen: &mut Vec<String>) -> bool {
        match k {
            Kind::Scalar(Scalar::Object) => true,
            Kind::Bounded(k, _) => visit(d, k, seen),
            Kind::Named(n) if !seen.contains(n) => {
                seen.push(n.clone());
                let held = match &d.get(n).unwrap().body {
                    Body::Message(f) | Body::Struct(f) => f.iter().any(|f| visit(d, &f.kind, seen)),
                    Body::Union(v) => !v.is_empty() && v.iter().all(|v| v.kind.as_ref().is_some_and(|k| visit(d, k, seen))),
                    _ => false,
                };
                seen.pop();
                held
            }
            _ => false,
        }
    }
    visit(d, kind, &mut Vec::new())
}

fn entry(m: Mark, d: &Definitions, k: &Kind) -> String {
    let walk = walk(m, d, k, true, false);
    format!("{{ let mut c = messages::wire::Cursor::new(bytes); let mut out = Vec::new(); {walk} out.extend(c.rest()); Some(out) }}")
}

fn methods(m: Mark, name: &str, code: &str, params: &str, args: &str) -> String {
    let (value, what) = (m.value(), m.what());
    format!("    /// Visit every declared {what}; malformed data is None.\n    pub fn {name}({params}bytes: &[u8], visit: &mut dyn FnMut({value})) -> Option<()> {{\n        Self::{name}_mut({args}bytes, &mut |v| {{ visit(v); v }}).map(drop)\n    }}\n\n    /// Change every declared {what}, retaining unknown fields and absent writer tails.\n    pub fn {name}_mut({params}bytes: &[u8], change: &mut dyn FnMut({value}) -> {value}) -> Option<Vec<u8>> {{\n        {code}\n    }}\n")
}

pub(crate) fn rust(api: &Api) -> String {
    let d = &api.defs;
    let g = crate::rust::Gen::new(d);
    let mut out = String::new();
    let mut tests = String::new();
    for m in [Mark::Objects, Mark::Clocks] {
        let walked = m.name();
        for ty in d.types.iter().filter(|t| m.contains(d, &Kind::Named(t.name.clone()))) {
            let name = camel(&ty.name);
            let code = match &ty.body {
                Body::Message(fields) | Body::Struct(fields) => {
                    let fixed = matches!(ty.body, Body::Struct(_));
                    let mut code = format!("let mut v = {name}::default(); let mut c = messages::wire::Cursor::new(bytes); let mut out = Vec::new();");
                    for field in fields {
                        let take = if fixed { format!("v.{} = {};", crate::rust::ident(&field.name), g.fixed(&field.kind).1) } else { g.field(field).1 };
                        let map = if m.field(d, field) {
                            let change = match (&field.kind, fixed) {
                                (Kind::Scalar(s), true) => m.scalar(*s, &format!("{}::from_le_bytes(c.fixed()?)", s.native().name()), &|v| format!("out.extend({v}.to_le_bytes());")),
                                (_, true) => unreachable!("a struct's walked field is a scalar"),
                                (kind, false) => walk(m, d, kind, false, field.clock),
                            };
                            format!("let bytes = &bytes[at..end]; let mut c = messages::wire::Cursor::new(bytes); {change}")
                        } else { "out.extend(&bytes[at..end]);".into() };
                        // A message's field an older writer lacked takes its default; but a missing object reference
                        // (a cut payload: no version appended one) would read as object 0, so it is malformed.
                        let missing = if m == Mark::Objects && !fixed && requires(d, &field.kind) { " else { return None; }" } else { "" };
                        code += &format!("if c.more() {{ let at = bytes.len() - c.left(); {{ let c = &mut c; {take} }} let end = bytes.len() - c.left(); {{ {map} }} }}{missing}");
                    }
                    code + "out.extend(c.rest()); Some(out)"
                }
                Body::Union(variants) => {
                    let arms: String = variants.iter().filter_map(|v| v.kind.as_ref().filter(|k| m.contains(d, k)).map(|k| format!("{} => {} ,", v.id, entry(m, d, k)))).collect();
                    format!("{name}::decode(bytes)?; let mut c = messages::wire::Cursor::new(bytes); let tag = c.unsigned(u16::MAX.into())?; let bytes = c.bytes()?; let mapped = match tag {{ {arms} _ => Some(bytes.to_vec()) }}?; let mut out = Vec::new(); messages::wire::varint(&mut out, tag); messages::wire::bytes(&mut out, &mapped); out.extend(c.rest()); Some(out)")
                }
                _ => unreachable!(),
            };
            out += &format!("#[allow(unused_mut, unused_variables, unused_assignments)]\nimpl {name} {{\n{}\n}}\n", methods(m, walked, &code, "", ""));
            tests += &format!("{{ let mut bytes = Vec::new(); {name}::default().write(&mut bytes); let mapped = {name}::{walked}_mut(&bytes, &mut |v| v + 128).unwrap(); assert_eq!({name}::{walked}_mut(&mapped, &mut |v| v - 128), Some(bytes), \"{name}\"); }}\n");
        }
        for (name, entries, result) in [("Command", &api.commands, false), ("Command", &api.commands, true), ("Notify", &api.notifies, false)] {
            let mut arms = String::new();
            for e in entries {
                let kind = if result || e.params.is_none() { e.kind.clone() } else { e.params.as_ref().map(|p| Kind::Named(p.clone())) };
                if let Some(k) = kind.filter(|k| m.contains(d, k)) {
                    arms += &format!("({}, {}) => {},", e.part.0, e.id, entry(m, d, &k));
                }
            }
            let code = format!("match (part, id) {{ {arms} _ => Some(bytes.to_vec()) }}");
            let method = if result { format!("result_{walked}") } else { walked.to_string() };
            out += &format!("#[allow(unused_variables)]\nimpl {name} {{\n{}\n}}\n", methods(m, &method, &code, "part: u16, id: u16, ", "part, id, "));
            if m == Mark::Objects && name == "Notify" {
                // Who a relayed notification is for: the owner of the object it names, or (naming none) every source.
                let scopes: String = entries.iter().map(|e| {
                    let kind = if e.params.is_none() { e.kind.clone() } else { e.params.as_ref().map(|p| Kind::Named(p.clone())) };
                    let scoped = kind.as_ref().is_some_and(|k| requires(d, k));
                    format!("({}, {}) => Some({scoped}),", e.part.0, e.id)
                }).collect();
                out += &format!("impl Notify {{\n    /// Whether this notification always names an object (it is for that object's owner: Some(true)), may name\n    /// none (Some(false): naming none, it is every source's), or is one this version does not know (None).\n    pub fn object_scoped(part: u16, id: u16) -> Option<bool> {{\n        match (part, id) {{ {scopes} _ => None }}\n    }}\n}}\n");
            }
        }
    }
    out + &format!("#[cfg(test)]\n#[test]\nfn generated_object_accessors_round_trip_every_definition() {{\n{tests}}}\n")
}
