//! The protocol's messages as one model, whatever language renders them: each version's definitions
//! (`<version>.json`) read with their own rules, and the append-only rule between consecutive versions. The backends
//! (rust.rs, swift.rs) only render a version; they never decide anything about the wire.

use crate::json::Json;
use std::collections::BTreeMap;

/// Scalar field types (each backend maps every one). Besides these: a message type's name (a nested message, sized so
/// it can grow), `T?` (optional: a flag byte, then T) and `[T]` (a count, then each T).
pub const SCALARS: [&str; 6] = ["u8", "u16", "varint", "bytes", "string", "bool"];

/// Names no definition may use: keywords of the languages generated (as written, or as a type name once capitalized)
/// and names the generated code itself uses (`Frame`, the standard library's types), so every name is a plain
/// identifier in every output.
const RESERVED: &[&str] = &[
    // Rust
    "as", "async", "await", "box", "break", "const", "continue", "crate", "do", "dyn", "else", "enum", "extern", "false",
    "fn", "for", "gen", "if", "impl", "in", "let", "loop", "macro", "match", "mod", "move", "mut", "priv", "pub", "ref",
    "return", "self", "static", "struct", "super", "trait", "true", "try", "type", "typeof", "unsafe", "use", "where",
    "while", "yield", "abstract", "become", "final", "override", "unsized", "virtual",
    // Swift
    "any", "associatedtype", "case", "catch", "class", "default", "defer", "deinit", "extension", "fallthrough",
    "fileprivate", "func", "guard", "import", "init", "inout", "internal", "is", "nil", "open", "operator", "private",
    "precedencegroup", "protocol", "public", "repeat", "rethrows", "some", "subscript", "switch", "throw", "throws",
    "typealias", "var",
    // generated code
    "frame", "option", "none", "vec", "string", "reader",
];

/// A field's type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Scalar(&'static str),
    Message(String),
    Optional(Box<Kind>),
    List(Box<Kind>),
}

impl Kind {
    /// The type a field's text names; None when it names nothing (`names`: the message types of its version).
    pub fn parse(text: &str, names: &dyn Fn(&str) -> bool) -> Option<Kind> {
        if let Some(inner) = text.strip_suffix('?') {
            return Some(Kind::Optional(Box::new(Kind::parse(inner, names)?)));
        }
        if let Some(inner) = text.strip_prefix('[').and_then(|k| k.strip_suffix(']')) {
            return Some(Kind::List(Box::new(Kind::parse(inner, names)?)));
        }
        if let Some(scalar) = SCALARS.iter().find(|s| **s == text) {
            return Some(Kind::Scalar(scalar));
        }
        names(text).then(|| Kind::Message(text.to_string()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub kind: Kind,
}

/// A message: a frame when it has an id (it travels on its own), else a type other messages hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: Option<u8>,
    pub name: String,
    pub doc: String,
    pub fields: Vec<Field>,
    /// An acknowledgment: receiving it does not ask for an ack in turn.
    pub ack: bool,
}

/// One version's messages, by name.
pub type Version = BTreeMap<String, Message>;

fn word(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase()) && !RESERVED.contains(&name)
}

/// A name as a type: its first letter capitalized.
pub fn camel(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map(|c| c.to_ascii_uppercase().to_string() + chars.as_str()).unwrap_or_default()
}

/// Reads one definition file; checks its own rules (frame ids and names unique, known types, plain one-word names).
pub fn read(text: &str, version: u32) -> Result<Version, String> {
    let json = Json::parse(text)?;
    if json.get("version").and_then(Json::number) != Some(i64::from(version)) {
        return Err(format!("version {version}: the file says another version"));
    }
    let mut messages = BTreeMap::new();
    let lists = [("frames", true), ("types", false)];
    for (list, framed) in lists {
        let Some(items) = json.get(list).and_then(Json::list) else {
            if framed {
                return Err("no frames list".into());
            }
            continue;
        };
        for item in items {
            let id = if framed {
                Some(item.get("id").and_then(Json::number).filter(|id| (1..=255).contains(id)).ok_or("a frame id must be 1..255")? as u8)
            } else {
                None
            };
            let name = item.get("name").and_then(Json::text).filter(|n| word(n)).ok_or(format!("{list}: bad name"))?.to_string();
            let doc = item.get("doc").and_then(Json::text).unwrap_or_default().to_string();
            let ack = item.get("ack") == Some(&Json::Bool(true));
            let mut fields: Vec<(String, String)> = Vec::new();
            for field in item.get("fields").and_then(Json::list).ok_or(format!("{name}: no fields list"))? {
                let fname = field.get("name").and_then(Json::text).filter(|n| word(n)).ok_or(format!("{name}: bad field name"))?;
                let kind = field.get("type").and_then(Json::text).ok_or(format!("{name}.{fname}: no type"))?;
                if fields.iter().any(|(f, _)| f == fname) {
                    return Err(format!("{name}.{fname}: defined twice"));
                }
                fields.push((fname.into(), kind.into()));
            }
            if messages.contains_key(&name) || id.is_some_and(|id| messages.values().any(|(m, _): &(Message, _)| m.id == Some(id))) {
                return Err(format!("{name}: id or name used twice"));
            }
            messages.insert(name.clone(), (Message { id, name, doc, fields: Vec::new(), ack }, fields));
        }
    }
    let types = |n: &str| messages.get(n).is_some_and(|(m, _)| m.id.is_none());
    let mut out = Version::new();
    for (name, (message, fields)) in &messages {
        let fields = fields.iter().map(|(fname, text)| {
            let kind = Kind::parse(text, &types).ok_or(format!("{name}.{fname}: unknown type"))?;
            Ok(Field { name: fname.clone(), kind })
        });
        out.insert(name.clone(), Message { fields: fields.collect::<Result<_, String>>()?, ..message.clone() });
    }
    finite(&out)?;
    Ok(out)
}

/// Every message has a finite value: none holds itself other than through a list.
pub fn finite(messages: &Version) -> Result<(), String> {
    match messages.keys().find(|name| holds(messages, name, name, &mut Vec::new())) {
        Some(name) => Err(format!("{name}: holds itself other than through a list")),
        None => Ok(()),
    }
}

/// Whether a value of message `from` holds a `target` inline (directly or optionally, not behind a list): a type that
/// holds itself that way has no finite value, in any language.
fn holds(messages: &Version, from: &str, target: &str, seen: &mut Vec<String>) -> bool {
    fn inline(kind: &Kind) -> Option<&str> {
        match kind {
            Kind::Message(name) => Some(name),
            Kind::Optional(inner) => inline(inner),
            _ => None,
        }
    }
    for next in messages[from].fields.iter().filter_map(|f| inline(&f.kind)) {
        if next == target || (!seen.iter().any(|s| s == next) && {
            seen.push(next.to_string());
            holds(messages, next, target, seen)
        }) {
            return true;
        }
    }
    false
}

/// The append-only rule from `old` to `new`: every message stays (same name, same id, still an acknowledgment or
/// not) and keeps its fields, in order, as a prefix of its new fields; new messages take new names and ids.
pub fn check(old: &Version, new: &Version) -> Result<(), String> {
    for (name, message) in old {
        let Some(next) = new.get(name) else { return Err(format!("{name} was removed")) };
        if next.id != message.id {
            return Err(format!("{name}: its id changed"));
        }
        if next.ack != message.ack {
            return Err(format!("{name}: whether it is an acknowledgment changed"));
        }
        if next.fields.get(..message.fields.len()) != Some(&message.fields[..]) {
            return Err(format!("{name}: fields changed (only appending is allowed)"));
        }
    }
    Ok(())
}

/// Every version in `directory` (`1.json`, `2.json`, ... in order), each checked against the one before.
pub fn versions(directory: &std::path::Path) -> Result<Vec<Version>, String> {
    let mut out: Vec<Version> = Vec::new();
    for version in 1.. {
        let Ok(text) = std::fs::read_to_string(directory.join(format!("{version}.json"))) else { break };
        let messages = read(&text, version)?;
        if let Some(old) = out.last() {
            check(old, &messages).map_err(|e| format!("version {version}: {e}"))?;
        }
        out.push(messages);
    }
    if out.is_empty() {
        return Err("no 1.json".into());
    }
    Ok(out)
}

/// The newest version in `directory`, after checking every version against the one before.
pub fn load(directory: &std::path::Path) -> Result<Version, String> {
    versions(directory).map(|mut all| all.pop().unwrap())
}

#[cfg(test)]
#[path = "model.test.rs"]
mod tests;
