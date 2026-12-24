//! A definition set as data: the `messages::schema::Schema` table (each type's shape, fields' forms in order with
//! their `secret`/`clock` marks; the parts' commands and notifications), for walks that need no per-type code.
use crate::{api::Api, model::{Body, Content, Definitions, Kind, Scalar, Width}};

fn form(d: &Definitions, kind: &Kind) -> String {
    if kind.frames() { return "Form::List(&Form::Atom(Atom::Frame,0))".into() }
    match kind.plain() {
        Kind::Scalar(s) => match s {
            Scalar::String | Scalar::Bytes | Scalar::Ranges => "Form::Atom(Atom::Bytes,0)".into(),
            Scalar::Value => "Form::Atom(Atom::Value,0)".into(),
            Scalar::F64 => "Form::Atom(Atom::Fixed(8),8)".into(),
            Scalar::Bool => "Form::Atom(Atom::Fixed(1),1)".into(),
            s => format!("Form::Atom(Atom::Varint,{})", s.width().unwrap()),
        },
        Kind::Named(n) => format!("Form::Named({})", d.types.iter().position(|t| &t.name == n).unwrap()),
        Kind::Optional(k) => format!("Form::Optional(&{})", form(d, k)),
        Kind::List(k) => format!("Form::List(&{})", form(d, k)),
        Kind::Bounded(..) => unreachable!("plain"),
    }
}

/// The table named `name`: `d`'s types, then `more` (frame bodies of their own); `commands`/`notifies` its rows.
fn table(d: &Definitions, more: &[(&str, Body)], name: &str, commands: String, notifies: String) -> String {
    let all: Vec<(&str, &Body)> = d.types.iter().map(|t| (t.name.as_str(), &t.body)).chain(more.iter().map(|(n, b)| (*n, b))).collect();
    let labels: String = all.iter().map(|(_,body)| {
        let values: Vec<(u64,String,&str)> = match body {
            Body::Enum(_,values) => values.iter().map(|(id,name)|(u64::from(*id),crate::model::camel(name),"")).collect(),
            Body::Union(values) => values.iter().map(|v|(u64::from(v.id),crate::model::camel(&v.name),match v.kind.as_ref().map(Kind::plain) {Some(Kind::Scalar(s))=>s.name(),_=>""})).collect(),
            Body::Flags(values) => values.iter().map(|(bit,name)|(1u64 << bit,crate::model::camel(name),"")).collect(),
            _ => Vec::new(),
        };
        format!("&{values:?},")
    }).collect();
    let types: String = all.iter().map(|(_, body)| match body {
        Body::Message(fields) | Body::Struct(fields) => {
            let fields: String = fields.iter().map(|f| {
                let mut kind=f.kind.plain();
                for _ in 0.. {match kind {Kind::Optional(k)|Kind::List(k)=>kind=k.plain(),_=>break}}
                let scalar=match kind {Kind::Scalar(s)=>s.name(),_=>""};
                format!("Field {{ name:{:?},scalar:{scalar:?},form:{},secret:{},clock:{} }},", f.name, form(d,&f.kind),f.secret,f.clock)
            }).collect();
            format!("Shape::{}(&[{fields}]),\n", if matches!(body, Body::Struct(_)) { "Struct" } else { "Message" })
        }
        Body::Enum(width, values) => format!("Shape::Enum({},&{:?}),\n", if *width == Width::U8 { 1 } else { 2 }, values.iter().map(|v| v.0).collect::<Vec<_>>()),
        Body::Flags(bits) => format!("Shape::Flags({}),\n", bits.iter().fold(0u64, |mask, b| mask | 1u64 << b.0)),
        Body::Union(variants) => {
            let variants: String = variants.iter().map(|v| format!("({},{}),", v.id, v.kind.as_ref().map(|k| format!("Some({})", form(d, k))).unwrap_or("None".into()))).collect();
            format!("Shape::Union(&[{variants}]),\n")
        }
    }).collect();
    let names: Vec<_> = all.iter().map(|(n, _)| *n).collect();
    let titles: Vec<_> = names.iter().map(|n|crate::model::camel(n)).collect();
    let module = format!("{}_table", name.to_lowercase());
    format!("/// The definitions as data (`messages::schema`).\npub use {module}::{name};\nmod {module} {{\n    use messages::schema::{{Atom, Field, Form, Schema, Shape}};\n    pub static {name}: Schema = Schema {{ names:&{names:?},titles:&{titles:?},labels:&[{labels}],types:&[{types}],commands:&[{commands}],notifies:&[{notifies}] }};\n}}\n")
}

/// A parts' version: its types, commands (params, result) and notifications.
pub fn api(api: &Api, name: &str) -> String {
    let d = &api.defs;
    let commands = api.commands.iter().map(|e| format!("({},{},{},{}),\n", e.part.0, e.id, form(d, &Kind::Named(e.params.clone().unwrap())), e.kind.as_ref().map(|k| format!("Some({})", form(d, k))).unwrap_or("None".into()))).collect();
    let notifies = api.notifies.iter().map(|e| format!("({},{},{}),\n", e.part.0, e.id, form(d, e.kind.as_ref().unwrap()))).collect();
    table(d, &[], name, commands, notifies)
}

/// A single-file version's types and its frames' own bodies (named as their frames).
pub fn types(d: &Definitions, name: &str) -> String {
    let frames: Vec<(&str, Body)> = d.frames.iter().filter_map(|f| match &f.content {
        Content::Fields(fields) => Some((f.name.as_str(), Body::Message(fields.clone()))),
        Content::Type(_) => None,
    }).collect();
    table(d, &frames, name, String::new(), String::new())
}
