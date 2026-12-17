//! The parts' definitions, one JSON file per protocol version (`messages/api/<N>.json`), read and
//! rendered apart from `model`'s transport definitions, over the same types and runtime. A version has
//! `version`, `doc`, and lists `part` (`id`, `name`, `doc`), `type` (as `model` reads one),
//! `command` (`id`, `name` `<part>.<words>`, `doc`, `params`: a message, `result`: absent, nothing;
//! `key`: the params fields that make it "last one wins", as `model`'s methods) and `notify`
//! (`id`, `name`, `doc`, `type`). The old per-object directory layout remains readable for fixtures and landed trees.
//! Commands and notifications may declare `calls`:
//! message fields referring to opposite-direction call numbers on the same route (u64 or u64?, in field order), and
//! `calls_zero`: a subset whose zero means no call (kept unchanged), and `tickets`: u64 fields naming a journal row's
//! lifetime (the app's journal numbers them). A keyed
//! command may be a `report` (true): the app sends it as its UI state changes, so a replay never waits for it.
//! A notification may be a whole `state`: the fields naming its object (a link sends an object's newest state once the
//! receiver took its last one); or a `once`-notification: the fields naming whose it is (a union field by its variant,
//! whose `limit` is its lifetime: a link keeps the newest of a key waiting and drops it past its lifetime).
//! A command's or
//! notification's id is its part's own. Ids are explicit: two objects with one id fail, naming both; nothing is
//! renumbered.

use crate::json::Json;
use crate::model::{self, Body, Definitions, Kind, camel, word};
use std::path::Path;

#[derive(Debug, PartialEq)]
pub struct Part {
    pub id: u16,
    pub name: String,
    pub doc: String,
}

/// A command (`kind`: its result) or a notification (`kind`: its data); `params` only a command's.
#[derive(Debug, PartialEq)]
pub struct Entry {
    pub part: (u16, String),
    pub id: u16,
    /// Its own name within its part (dotted words: `queue.add`).
    pub name: String,
    pub doc: String,
    pub params: Option<String>,
    pub kind: Option<Kind>,
    /// A command's params fields (in their order) that make it "last one wins": a newer one with the same values
    /// replaces an older one not yet delivered (none: one key for the whole command). Absent: each is delivered.
    pub key: Option<Vec<String>>,
    /// Message fields referring to the other side's call numbers on the same route; metadata, not wire data.
    pub calls: Vec<String>,
    /// Call-reference fields whose zero means absent, never a call to renumber.
    pub calls_zero: Vec<String>,
    /// Message fields naming a journal row's lifetime (its ticket, the app's journal's numbering); metadata, not wire data.
    pub tickets: Vec<String>,
    /// A keyed command the app sends as its UI state changes (what it shows, its sizes, its settings): a replay never
    /// waits for one. Any other keyed command is a change the helper's later frames follow. Metadata, not wire data.
    pub report: bool,
    /// A notification that is a whole state (spec mosh.md:9-16, last-wins): the message fields naming its object. A link
    /// holds at most one of an object's states waiting, the newest, and sends it once the receiver took the last one.
    /// Metadata, not wire data.
    pub state: Option<Vec<String>>,
    /// A once-notification (spec mosh.md:33-34): the message fields naming whose it is (a union field: by its variant,
    /// whose `limit` is its lifetime). A link keeps the newest of a key waiting and drops it past its lifetime.
    /// Metadata, not wire data.
    pub once: Option<Vec<String>>,
}

#[derive(Debug, PartialEq)]
pub struct Api {
    /// The version, its doc and its types (in name order, each union's inline variant messages right after it).
    pub defs: Definitions,
    /// In id order, as are each part's commands and notifications.
    pub parts: Vec<Part>,
    pub commands: Vec<Entry>,
    pub notifies: Vec<Entry>,
    /// Explicit string names attached to an enum's numeric values; metadata, not wire fields.
    pub names: Vec<(String, Vec<(u16, String, String)>)>,
}

const DIRS: [&str; 4] = ["part", "type", "command", "notify"];
/// What the outputs name themselves next to the types.
const RESERVED: [&str; 4] = ["command", "commands", "notify", "call"];

fn json(path: &Path) -> Result<Json, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Json::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// A directory's entries, sorted.
fn names(dir: &Path) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let name = entry.map_err(|e| format!("{}: {e}", dir.display()))?.file_name();
        out.push(name.into_string().map_err(|n| format!("{}: {n:?}: not UTF-8", dir.display()))?);
    }
    out.sort();
    Ok(out)
}

/// Each id once: a clash names both.
fn unique<'a>(items: impl Iterator<Item = ((u16, u16), &'a str)>, what: &str) -> Result<(), String> {
    let mut seen = std::collections::BTreeMap::new();
    for (id, name) in items {
        if let Some(other) = seen.insert(id, name) {
            return Err(format!("{what} id {} used twice: {other} and {name}", id.1));
        }
    }
    Ok(())
}

/// One version directory, checked: every object named after its file, every name and id once, every type known.

fn objects(dir: &Path, _version: u32) -> Result<(Json, [Vec<Json>; 4]), String> {
    let single = dir.is_file();
    let top = json(&if single { dir.to_path_buf() } else { dir.join("version.json") })?;
    if let Json::Object(pairs) = &top && let Some((key, _)) = pairs.iter().find(|(k, _)| k != "version" && k != "doc" && !(single && DIRS.contains(&k.as_str()))) {
        return Err(if single { format!("{key}: only version, doc and part/type/command/notify lists") }
            else { format!("version.json: {key}: only version and doc (objects go one file each)") });
    }
    let mut objects: [Vec<Json>; 4] = Default::default();
    let mut additions: [Vec<Json>; 4] = Default::default();
    if single {
        for (at, name) in DIRS.iter().enumerate() {
            if let Some(value) = top.get(name) {
                additions[at] = value.list().ok_or_else(|| format!("{name}: objects must be a list"))?.to_vec();
            }
        }
    } else {
        for name in names(dir)? {
            let Some(at) = DIRS.iter().position(|d| *d == name) else {
                if name == "version.json" { continue }
                return Err(format!("{name}: neither version.json nor one of {}", DIRS.join(", ")));
            };
            for file in names(&dir.join(&name))? {
                let item = json(&dir.join(&name).join(&file))?;
                let declared = model::text(&item, "name", &file)?;
                if format!("{declared}.json") != file { return Err(format!("{name}/{file}: a file is named after its object")) }
                additions[at].push(item);
            }
        }
    }
    for (at, items) in additions.into_iter().enumerate() {
        let mut seen = std::collections::BTreeSet::new();
        for item in items {
            let declared = model::text(&item, "name", DIRS[at])?;
            if !seen.insert(declared.to_string()) { return Err(format!("{}: repeated object {declared}", DIRS[at])) }
            objects[at].push(item);
        }
    }
    for items in &mut objects { items.sort_by(|a, b| a.get("name").and_then(Json::text).cmp(&b.get("name").and_then(Json::text))); }
    Ok((top, objects))
}

pub fn read(dir: &Path, version: u32) -> Result<Api, String> {
    let (top, objects) = objects(dir, version)?;
    let [parts, types, commands, notifies] = objects;
    let mut names = Vec::new();
    for ty in &types {
        let values = ty.get("values").and_then(Json::list).unwrap_or_default();
        if !values.iter().any(|v| v.get("text").is_some()) { continue }
        let name = model::text(ty, "name", "type")?;
        if ty.get("kind").and_then(Json::text) != Some("enum") { return Err(format!("{name}: text names require an enum")) }
        let mut entries = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for value in values {
            let text = model::text(value, "text", name)?;
            if text.is_empty() || !seen.insert(text) { return Err(format!("{name}: text names must be nonempty and unique")) }
            entries.push((model::number(value, "id", name, 0xffff)? as u16, model::text(value, "name", name)?.to_string(), text.to_string()));
        }
        names.push((name.to_string(), entries));
    }
    if let Some(t) = types.iter().filter_map(|t| t.get("name").and_then(Json::text)).find(|n| RESERVED.contains(n)) {
        return Err(format!("type/{t}.json: {t} is the outputs' own name"));
    }
    let doc = Json::Object(vec![("version".into(), top.get("version").cloned().unwrap_or(Json::Null)), ("doc".into(), Json::Text(model::doc(&top))), ("types".into(), Json::List(types))]);
    let defs = model::from(&doc, version)?;
    // Object identity is declared by type, never inferred when forwarding. Catch the common omission here.
    for ty in &defs.types {
        if let Body::Message(fields) | Body::Struct(fields) = &ty.body {
            for field in fields {
                let mut kind = &field.kind;
                for _ in 0.. { match kind { Kind::Optional(k) | Kind::List(k) => kind = k, _ => break } }
                if *kind == Kind::Scalar(model::Scalar::U32)
                    && field.name.split('_').any(|n| ["object", "objects", "pty", "ptys", "pane", "panes"].contains(&n)) {
                    return Err(format!("{}.{}: an object reference uses type object, not u32", ty.name, field.name));
                }
            }
        }
    }
    let mut list = Vec::new();
    for item in &parts {
        let name = model::text(item, "name", "part")?;
        if !word(name) || name.contains('_') {
            return Err(format!("part/{name}.json: a part's name is one word"));
        }
        list.push(Part { id: model::number(item, "id", name, 0xffff)? as u16, name: name.into(), doc: model::doc(item) });
    }
    list.sort_by_key(|p| p.id);
    unique(list.iter().map(|p| ((0, p.id), p.name.as_str())), "part")?;
    let entries = |items: &[Json], what: &str| -> Result<Vec<Entry>, String> {
        let mut out = Vec::new();
        for item in items {
            let full = model::text(item, "name", what)?;
            let at = || format!("{what}/{full}.json");
            let (part, name) = full.split_once('.').ok_or_else(|| format!("{}: a name is <part>.<words>", at()))?;
            let part = list.iter().find(|p| p.name == part).ok_or_else(|| format!("{}: no part {part}", at()))?;
            if !name.split('.').all(word) {
                return Err(format!("{}: a name is <part>.<words>", at()));
            }
            let (params, kind) = match what {
                "command" => (Some(model::text(item, "params", &at())?.to_string()), item.get("result").map(|_| model::kind(item, "result", &at())).transpose()?),
                _ => (None, Some(model::kind(item, "type", &at())?)),
            };
            let fields = match params.as_ref().map(|p| defs.get(p).map(|t| &t.body)) {
                Some(Some(Body::Message(fields))) => fields.as_slice(),
                Some(_) => return Err(format!("{}: params are a message type", at())),
                None => match &kind {
                    Some(Kind::Named(n)) => match defs.get(n).map(|t| &t.body) { Some(Body::Message(f)) => f.as_slice(), _ => &[] },
                    _ => &[],
                },
            };
            let selected = |attribute: &str| -> Result<Option<Vec<String>>, String> { Ok(match item.get(attribute) {
                None => None,
                Some(k) => {
                    let names: Option<Vec<String>> = k.list().and_then(|k| k.iter().map(|n| n.text().map(String::from)).collect());
                    let order: Option<Vec<usize>> = names.iter().flatten().map(|n| fields.iter().position(|f| &f.name == n)).collect();
                    match (names, order) {
                        (Some(names), Some(order)) if order.windows(2).all(|w| w[0] < w[1]) => Some(names),
                        _ => return Err(format!("{}: {} is a list of its {} fields, each once, in their order", at(), if attribute=="key" { "a key" } else { attribute }, if what=="command" { "params'" } else { "message's" })),
                    }
                }
            }) };
            let key = if what=="command" { selected("key")? } else { None };
            let (state, once) = (selected("state")?, selected("once")?);
            if state.is_some() && what=="command" { return Err(format!("{}: a command has no state", at())) }
            if once.is_some() && what=="command" { return Err(format!("{}: a command has no once", at())) }
            let report = match item.get("report") {
                None => false, Some(Json::Bool(value)) => *value,
                Some(_) => return Err(format!("{}: report is a boolean", at())),
            };
            if report && key.is_none() { return Err(format!("{}: a report is a keyed command", at())) }
            let calls = selected("calls")?.unwrap_or_default();
            for field in fields.iter().filter(|f| calls.contains(&f.name)) {
                if !matches!(&field.kind, Kind::Scalar(model::Scalar::U64))
                    && !matches!(&field.kind, Kind::Optional(k) if **k==Kind::Scalar(model::Scalar::U64)) {
                    return Err(format!("{}: call reference {} is u64 or u64?",at(),field.name));
                }
            }
            let calls_zero = selected("calls_zero")?.unwrap_or_default();
            if !calls_zero.iter().all(|f| calls.contains(f)) { return Err(format!("{}: calls_zero is a subset of calls", at())) }
            let tickets = selected("tickets")?.unwrap_or_default();
            if let Some(field) = fields.iter().find(|f| tickets.contains(&f.name) && f.kind != Kind::Scalar(model::Scalar::U64)) {
                return Err(format!("{}: ticket reference {} is u64", at(), field.name));
            }
            if kind.as_ref().is_some_and(|k| k.frames() || !model::known(&defs, k)) {
                return Err(format!("{}: unknown type", at()));
            }
            let id = model::number(item, "id", &at(), 0xffff)? as u16;
            out.push(Entry { part: (part.id, part.name.clone()), id, name: name.into(), doc: model::doc(item), params, kind, key, calls, calls_zero, tickets, report, state, once });
        }
        out.sort_by_key(|e| (e.part.0, e.id));
        let names: Vec<_> = out.iter().map(|e| format!("{}.{}", e.part.1, e.name)).collect();
        unique(out.iter().zip(&names).map(|(e, n)| ((e.part.0, e.id), n.as_str())), what)?;
        // Their outputs' names (`queue.add` and `queue_add` are both `QueueAdd`).
        let mut seen = std::collections::BTreeMap::new();
        for (e, n) in out.iter().zip(&names) {
            if let Some(other) = seen.insert((e.part.0, camel(&e.name)), n) {
                return Err(format!("{what} {other} and {n}: one name in the outputs"));
            }
        }
        Ok(out)
    };
    let (commands, notifies) = (entries(&commands, "command")?, entries(&notifies, "notify")?);
    Ok(Api { defs, parts: list, commands, notifies, names })
}

/// The append-only rule between consecutive versions: `model::check` for the types; every part, command and
/// notification stays with its numbers, names and types.
pub fn check(old: &Api, new: &Api) -> Result<(), String> {
    model::check(&old.defs, &new.defs)?;
    for (name, values) in &old.names {
        if !new.names.iter().any(|(n, entries)| n == name && values.iter().all(|v| entries.contains(v))) {
            return Err(format!("{name}: text names removed or changed"));
        }
    }
    for p in &old.parts {
        if !new.parts.iter().any(|n| (n.id, &n.name) == (p.id, &p.name)) {
            return Err(format!("part {}: removed or changed", p.name));
        }
    }
    for (old, new, what) in [(&old.commands, &new.commands, "command"), (&old.notifies, &new.notifies, "notify")] {
        for e in old {
            // A key, a report, a state and a once are matching metadata, no wire (captures read as they did): each may be
            // gained, never lost or changed.
            if !new.iter().any(|n| (&n.part, n.id, &n.name, &n.params, &n.kind) == (&e.part, e.id, &e.name, &e.params, &e.kind)
                && (n.key == e.key || e.key.is_none()) && (n.report || !e.report) && (n.state == e.state || e.state.is_none()) && (n.once == e.once || e.once.is_none()) && e.calls.iter().all(|f|n.calls.contains(f))
                && e.calls_zero.iter().all(|f| n.calls_zero.contains(f)) && e.tickets.iter().all(|f| n.tickets.contains(f))) {
                return Err(format!("{what} {}.{}: removed or changed", e.part.1, e.name));
            }
        }
    }
    Ok(())
}

/// Every version in `directory` (`1.json`, `2.json`, ... in order), each checked against the one before.
/// The old per-object directories remain readable for fixtures and landed-tree comparisons.
pub fn versions(directory: &Path) -> Result<Vec<Api>, String> {
    let mut out: Vec<Api> = Vec::new();
    for version in 1.. {
        let legacy = directory.join(version.to_string());
        let dir = if legacy.is_dir() { legacy } else { directory.join(format!("{version}.json")) };
        if !dir.exists() {
            break;
        }
        let next = read(&dir, version).map_err(|e| format!("version {version}: {e}"))?;
        if let Some(old) = out.last() {
            check(old, &next).map_err(|e| format!("version {version}: {e}"))?;
        }
        out.push(next);
    }
    if out.is_empty() {
        return Err(format!("{}: no 1.json or 1/", directory.display()));
    }
    Ok(out)
}


/// Entries by part: (part's camel name, its lower name, [(entry's camel name, its lower name, entry)]).
fn by_part(entries: &[Entry]) -> Vec<(String, String, Vec<(String, String, &Entry)>)> {
    let mut out: Vec<(String, String, Vec<(String, String, &Entry)>)> = Vec::new();
    for e in entries {
        let item = (camel(&e.name), model::lower(&e.name), e);
        match out.last_mut() {
            Some(last) if last.1 == e.part.1 => last.2.push(item),
            _ => out.push((camel(&e.part.1), e.part.1.clone(), vec![item])),
        }
    }
    out
}

/// Whether a type's values compare exactly (no f64 or value inside): it derives Eq, Hash and Ord too.
fn exact(d: &Definitions, k: &Kind, seen: &mut Vec<String>) -> bool {
    match k.plain() {
        Kind::Scalar(s) => !matches!(s, model::Scalar::F64 | model::Scalar::Value),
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

/// The types' declarations: their behaviour is helper/protocol/derive's (`Wire`), from the `#[wire]` attributes written here.
fn declarations(g: &crate::rust::Gen, d: &Definitions) -> String {
    use crate::rust::{Gen, ident};
    let mut out = String::new();
    let attrs = |entries: Vec<String>| if entries.is_empty() { String::new() } else { format!("    #[wire({})]\n", entries.join(", ")) };
    for t in &d.types {
        let (ty, docs) = (camel(&t.name), Gen::docs(&t.doc, ""));
        let eq = if exact(d, &Kind::Named(t.name.clone()), &mut Vec::new()) { ", Eq, Hash, PartialOrd, Ord" } else { "" };
        match &t.body {
            Body::Struct(fields) => {
                let owned: String = fields.iter().map(|f| {
                    let default = f.default.as_ref().map(|_| attrs(vec![format!("default = {}", g.literal(f, true, ""))])).unwrap_or_default();
                    format!("{}{default}    pub {}: {},\n", Gen::docs(&f.doc, "    "), ident(&f.name), g.own(&f.kind))
                }).collect();
                out += &format!("{docs}#[derive(Clone, Copy, Debug, PartialEq{eq}, Wire)]\n#[wire(fixed)]\npub struct {ty} {{\n{owned}}}\n\n");
            }
            Body::Flags(bits) => {
                let fields: String = bits.iter().map(|(b, n)| format!("    #[wire(bit = {b})]\n    pub {}: bool,\n", ident(n))).collect();
                out += &format!("{docs}#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Wire)]\n#[wire(flags)]\npub struct {ty} {{\n{fields}    /// Bits this version does not name, kept.\n    pub unknown: u64,\n}}\n\n");
            }
            Body::Message(fields) => {
                let owned: String = fields.iter().map(|f| {
                    let mut entries = Vec::new();
                    match &f.universe {
                        Some(model::Universe::Count(n)) => entries.push(format!("universe = {n}")),
                        Some(model::Universe::Field(u)) => entries.push(format!("universe = {}", ident(u))),
                        None => {}
                    }
                    if f.default.is_some() { entries.push(format!("default = {}", g.literal(f, true, ""))); }
                    entries.extend(f.kind.bound().map(|b| format!("max = {}", b.bytes)));
                    entries.extend(f.bits.map(|b| format!("bits = {b}")));
                    format!("{}{}    pub {}: {},\n", Gen::docs(&f.doc, "    "), attrs(entries), ident(&f.name), g.own(&f.kind))
                }).collect();
                out += &format!("{docs}#[derive(Clone, Debug, PartialEq{eq}, Wire)]\npub struct {ty} {{\n{owned}}}\n\n");
            }
            Body::Enum(width, values) => {
                let entries: Vec<String> = values.iter().map(|(n, v)| format!("{v} = {n}")).collect();
                let width = if *width == model::Width::U8 { "u8" } else { "u16" };
                out += &format!("{docs}/// Open: a number this version does not name is kept.\n#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Wire)]\n#[wire({width}, {})]\npub struct {ty}(pub u16);\n\n", entries.join(", "));
            }
            Body::Union(variants) => {
                let cases: String = variants.iter().map(|v| {
                    let max = v.kind.as_ref().and_then(|k| k.bound()).map(|b| format!(", max = {}", b.bytes)).unwrap_or_default();
                    let holds = v.kind.as_ref().map(|k| format!("({})", g.own(k))).unwrap_or_default();
                    format!("    #[wire(id = {}{max})]\n    {}{holds},\n", v.id, camel(&v.name))
                }).collect();
                out += &format!("{docs}#[derive(Clone, Debug, PartialEq{eq}, Wire)]\npub enum {ty} {{\n{cases}    /// A variant this version does not know: its tag and its bytes, kept.\n    Unknown(u16, Vec<u8>),\n}}\n\n");
            }
        }
    }
    out
}

pub fn rust(api: &Api) -> String {
    let g = crate::rust::Gen::new(&api.defs);
    let types = declarations(&g, &api.defs);
    let mut out = format!("// Generated by helper/protocol/codegen from a parts' definitions directory (version {}): do not edit.\n\npub const VERSION: u32 = {};\n\nuse derive::Wire;\n\n{types}", api.defs.version, api.defs.version);
    for (name, values) in &api.names {
        let entries: String = values.iter().map(|(_, key, text)| format!("    pub const {}: &str = {};\n", key.to_ascii_uppercase(), Json::Text(text.clone()).write())).collect();
        let all = values.iter().map(|(_, key, _)| key.to_ascii_uppercase()).collect::<Vec<_>>().join(", ");
        out += &format!("/// The declared string names of {}.\npub mod {name}_names {{\n{entries}    pub const ALL: &[&str] = &[{all}];\n}}\n\n", camel(name));
    }
    out += "/// A command's descriptor (`commands::<Part><Command>`): its numbers, params and result.\npub trait Call {\n    const PART: u16;\n    const ID: u16;\n    const NAME: &'static str;\n    /// Its \"last one wins\" params fields (`api::Entry::key`).\n    const KEY: Option<&'static [&'static str]>;\n    type Params;\n    type Result;\n    fn command(params: Self::Params) -> Command;\n    fn read_result(bytes: &[u8]) -> Option<Self::Result>;\n    fn write_result(v: &Self::Result, out: &mut Vec<u8>);\n}\n\n";
    let (mut descriptors, mut results) = (String::new(), String::new());
    for (enumeration, module, plural, entries) in [("Command", "command", "commands", &api.commands), ("Notify", "notify", "notifications", &api.notifies)] {
        let (mut cases, mut inner, mut ids, mut writes, mut reads) = (String::new(), String::new(), String::new(), String::new(), String::new());
        for (p, part, list) in by_part(entries) {
            cases += &format!("    {p}({module}::{p}),\n");
            inner += &format!("    #[derive(Clone, Debug, PartialEq)]\n    pub enum {p} {{\n");
            for (v, _, e) in list {
                let arm = format!("Self::{p}({module}::{p}::{v}(ref v))");
                let (ty, read_, write) = match &e.params {
                    Some(params) => (format!("super::{}", camel(params)), format!("{}::decode(bytes)?", camel(params)), "v.write(out)".to_string()),
                    None => {
                        let (_, read_, write) = g.top(e.kind.as_ref(), "");
                        (g.top(e.kind.as_ref(), "super::").0, format!("{read_}?"), format!("{{ {write} }}"))
                    }
                };
                inner += &format!("        {v}({ty}),\n");
                ids += &format!("            {arm} => ({}, {}),\n", e.part.0, e.id);
                writes += &format!("            {arm} => {write},\n");
                reads += &format!("            ({}, {}) => Some(Self::{p}({module}::{p}::{v}({read_}))),\n", e.part.0, e.id);
                let Some(params) = &e.params else { continue };
                // `super::`: a descriptor is named as a type of its part may be (`example_echo`).
                let (result, read_result, write_result) = g.top(e.kind.as_ref(), "super::");
                results += &format!("            ({}, {}) => Some(<commands::{p}{v} as Call>::read_result(bytes).is_some()),\n", e.part.0, e.id);
                descriptors += &format!("/// {part}.{}{}\npub struct {p}{v};\n\n#[allow(unused_variables)]\nimpl Call for {p}{v} {{\n    const PART: u16 = {};\n    const ID: u16 = {};\n    const NAME: &'static str = \"{part}.{}\";\n    const KEY: Option<&'static [&'static str]> = {};\n    type Params = super::{};\n    type Result = {result};\n\n    fn command(params: Self::Params) -> Command {{\n        Command::{p}(command::{p}::{v}(params))\n    }}\n\n    fn read_result(bytes: &[u8]) -> Option<{result}> {{\n        {read_result}\n    }}\n\n    fn write_result(v: &{result}, out: &mut Vec<u8>) {{\n        {write_result}\n    }}\n}}\n\n",
                    e.name, if e.doc.is_empty() { String::new() } else { format!(": {}", e.doc) }, e.part.0, e.id, e.name, e.key.as_ref().map_or("None".into(), |k| format!("Some(&[{}])", quoted(k))), camel(params));
            }
            inner += "    }\n";
        }
        out += &format!("/// The app's {plural} (spec \"How protocol works?\"): one variant per part, each the part's own.\n#[derive(Clone, Debug, PartialEq)]\npub enum {enumeration} {{\n{cases}}}\n\n/// Each part's {plural}.\npub mod {module} {{\n{inner}}}\n\n#[allow(unused_variables)]\nimpl {enumeration} {{\n    /// Its part's number and its own within the part.\n    pub fn id(&self) -> (u16, u16) {{\n        match *self {{\n{ids}        }}\n    }}\n\n    /// Writes its data.\n    pub fn write(&self, out: &mut Vec<u8>) {{\n        match *self {{\n{writes}        }}\n    }}\n\n    pub fn encoded(&self) -> Vec<u8> {{\n        let mut out = Vec::new();\n        self.write(&mut out);\n        out\n    }}\n\n    /// One from its part's number, its own and its data; None for one this version does not know or data that does\n    /// not read.\n    pub fn read(part: u16, id: u16, bytes: &[u8]) -> Option<Self> {{\n        match (part, id) {{\n{reads}            _ => None,\n        }}\n    }}\n}}\n\n");
    }
    let mut objects = String::new();
    for entry in &api.commands {
        let name = entry.params.as_ref().unwrap();
        let Body::Message(fields) = &api.defs.get(name).unwrap().body else { unreachable!() };
        if let Some((field, get)) = fields.iter().find_map(|field| match &field.kind {
            Kind::Scalar(model::Scalar::Object) => Some((field, "map")),
            Kind::Optional(kind) if **kind == Kind::Scalar(model::Scalar::Object) => Some((field, "and_then")),
            _ => None,
        }) {
            objects += &format!("            ({}, {}) => {}::decode(bytes).{get}(|v| v.{}),\n", entry.part.0, entry.id, camel(name), crate::rust::ident(&field.name));
        }
    }
    out += &format!("#[allow(unused_variables)]\nimpl Command {{\n    /// The declared object; none for an unscoped or unreadable command.\n    pub fn object(part: u16, id: u16, bytes: &[u8]) -> Option<u32> {{\n        match (part, id) {{\n{objects}            _ => None,\n        }}\n    }}\n\n    /// Whether `bytes` read whole as the result of the command `(part, id)`; none for a command this version does not\n    /// know (a relay checks what a host answers before anything reads it).\n    pub fn result_reads(part: u16, id: u16, bytes: &[u8]) -> Option<bool> {{\n        match (part, id) {{\n{results}            _ => None,\n        }}\n    }}\n}}\n\n");
    out += &format!("/// Each command's descriptor.\npub mod commands {{\n    #[allow(unused_imports)]\n    use super::{{Call, Command, command}};\n\n{}}}\n\n", indent(&descriptors));
    out + &crate::objects::rust(api) + &crate::calls::rust(api)
}

fn swift_sections(api: &Api, ns: &str) -> (String, String, String) {
    let g = crate::swift::Gen::new(&api.defs, ns);
    let mut header = format!("    public static let version: Swift.UInt32 = {}\n\n    /// A command's descriptor (`{ns}.Commands.<Part><Command>`): its numbers, params and result.\n    public protocol Call {{\n        associatedtype Params\n        associatedtype Result\n        static var part: Swift.UInt16 {{ get }}\n        static var id: Swift.UInt16 {{ get }}\n        static var name: Swift.String {{ get }}\n        /// Its \"last one wins\" params fields.\n        static var key: [Swift.String]? {{ get }}\n        static func command(_ params: Params) -> {ns}.Command\n        static func readResult(_ bytes: Swift.UnsafeRawBufferPointer) -> Result?\n        static func writeResult(_ v: Result, _ w: inout WireWriter)\n    }}\n\n", api.defs.version);
    let mut tail = String::new();
    for (name, values) in &api.names {
        let entries: String = values.iter().map(|(_, key, text)| format!("        public static let {} = {}\n", crate::swift::ident(key), Json::Text(text.clone()).write())).collect();
        let all = values.iter().map(|(_, key, _)| crate::swift::ident(key)).collect::<Vec<_>>().join(", ");
        tail += &format!("    /// The declared string names of {}.\n    public enum {}Names {{\n{entries}        public static let all: [Swift.String] = [{all}]\n    }}\n\n", camel(name), camel(name));
    }
    let mut descriptors = String::new();
    for (enumeration, plural, entries) in [("Command", "commands", &api.commands), ("Notify", "notifications", &api.notifies)] {
        let (mut cases, mut inner, mut ids, mut writes, mut reads) = (String::new(), String::new(), String::new(), String::new(), String::new());
        for (p, part, list) in by_part(entries) {
            let c = crate::swift::ident(&part);
            cases += &format!("        case {c}({p})\n");
            inner += &format!("        public enum {p}: Swift.Hashable, Swift.Sendable {{\n");
            for (v, lower, e) in list {
                let case = crate::swift::ident(&lower);
                let kind = e.params.as_ref().map_or(e.kind.clone(), |p| Some(Kind::Named(p.clone())));
                let (ty, decode, put) = match &kind {
                    Some(k) => (g.own(k), g.decode(k, "bytes"), g.put(k, "v", true)),
                    None => unreachable!("a notification has a type"),
                };
                inner += &format!("            case {case}({ty})\n");
                ids += &format!("            case .{c}(.{case}): ({}, {})\n", e.part.0, e.id);
                writes += &format!("            case .{c}(.{case}(let v)): {put}\n");
                reads += &format!("            case ({}, {}): {decode}.map {{ .{c}(.{case}($0)) }}\n", e.part.0, e.id);
                if e.params.is_none() { continue }
                let (result, read_result, write_result) = match &e.kind {
                    Some(k) => (g.own(k), g.decode(k, "bytes"), g.put(k, "v", true)),
                    None => ("Swift.Void".to_string(), "bytes.isEmpty ? () : nil".to_string(), String::new()),
                };
                descriptors += &format!("    /// {part}.{}{}\n    public enum {p}{v}: {ns}.Call {{\n        public typealias Params = {ty}\n        public typealias Result = {result}\n        public static let part: Swift.UInt16 = {}\n        public static let id: Swift.UInt16 = {}\n        public static let name = \"{part}.{}\"\n        public static let key: [Swift.String]? = {}\n\n        public static func command(_ params: Params) -> {ns}.Command {{ .{c}(.{case}(params)) }}\n\n        public static func readResult(_ bytes: Swift.UnsafeRawBufferPointer) -> Result? {{\n            {read_result}\n        }}\n\n        public static func writeResult(_ v: Result, _ w: inout WireWriter) {{\n            {write_result}\n        }}\n    }}\n\n",
                    e.name, if e.doc.is_empty() { String::new() } else { format!(": {}", e.doc) }, e.part.0, e.id, e.name, e.key.as_ref().map_or("nil".into(), |k| format!("[{}]", quoted(k))));
            }
            inner += "        }\n";
        }
        let known = if enumeration == "Notify" {
            let cases = entries.iter().map(|e| format!("({}, {})", e.part.0, e.id)).collect::<Vec<_>>().join(", ");
            format!("\n        /// Whether this version declares the notification, independently of its payload.\n        public static func knows(_ part: Swift.UInt16, _ id: Swift.UInt16) -> Swift.Bool {{\n            switch (part, id) {{\n            case {cases}: true\n            default: false\n            }}\n        }}\n")
        } else { String::new() };
        tail += &format!("    /// The app's {plural} (spec \"How protocol works?\"): one case per part, each the part's own.\n    public enum {enumeration}: Swift.Hashable, Swift.Sendable {{\n{cases}\n{inner}\n        /// Its part's number and its own within the part.\n        public var id: (part: Swift.UInt16, id: Swift.UInt16) {{\n            switch self {{\n{ids}            }}\n        }}\n\n        /// Writes its data.\n        public func write(_ w: inout WireWriter) {{\n            switch self {{\n{writes}            }}\n        }}\n\n        public func encoded() -> [Swift.UInt8] {{\n            var w = WireWriter()\n            write(&w)\n            return w.out\n        }}\n\n        /// One from its part's number, its own and its data; nil for one this version does not know or data that does\n        /// not read.\n        public static func read(_ part: Swift.UInt16, _ id: Swift.UInt16, _ bytes: Swift.UnsafeRawBufferPointer) -> {enumeration}? {{\n            switch (part, id) {{\n{reads}            default: nil\n            }}\n        }}\n{known}    }}\n\n");
    }
    let _ = &mut header;
    (header, tail, descriptors)
}

pub fn swift(api: &Api, ns: &str) -> String {
    let g = crate::swift::Gen::new(&api.defs, ns);
    let (header, tail, descriptors) = swift_sections(api, ns);
    format!("// Generated by helper/protocol/codegen from a parts' definitions directory (version {}): do not edit.\n\n/// The parts' types, `Commands` each command's descriptor.\npublic enum {ns} {{\n    public enum Commands {{}}\n}}\n\nextension {ns} {{\n{header}{}{tail}}}\n\nextension {ns}.Commands {{\n{descriptors}}}\n", api.defs.version, g.types())
}

/// Same Swift declarations as `swift()`, split into `{ns}.swift`, per-part `{ns}+<Part>.swift`, and
/// `{ns}+Commands.swift` so Swift compiles the protocol in parallel across cores instead of one 21k-line file.
pub fn swift_files(api: &Api, ns: &str) -> Vec<(String, String)> {
    let g = crate::swift::Gen::new(&api.defs, ns);
    let (header, tail, descriptors) = swift_sections(api, ns);
    let banner = format!("// Generated by helper/protocol/codegen from a parts' definitions directory (version {}): do not edit.\n\n", api.defs.version);
    let mut part_buckets: Vec<(String, String)> = api.parts.iter().map(|p| (p.name.clone(), String::new())).collect();
    let mut shared_types = String::new();
    for t in &api.defs.types {
        let prefix = t.name.split('_').next().unwrap_or("");
        if let Some((_, bucket)) = part_buckets.iter_mut().find(|(p, _)| p == prefix) {
            g.type_def(t, bucket);
        } else {
            g.type_def(t, &mut shared_types);
        }
    }
    let mut files = Vec::new();
    files.push((
        format!("{ns}.swift"),
        format!("{banner}/// The parts' types, `Commands` each command's descriptor.\npublic enum {ns} {{\n    public enum Commands {{}}\n}}\n\nextension {ns} {{\n{header}{shared_types}{tail}}}\n"),
    ));
    for (part, body) in part_buckets {
        if !body.is_empty() {
            files.push((format!("{ns}+{}.swift", camel(&part)), format!("{banner}extension {ns} {{\n{body}}}\n")));
        }
    }
    if !descriptors.is_empty() {
        files.push((format!("{ns}+Commands.swift"), format!("{banner}extension {ns}.Commands {{\n{descriptors}}}\n")));
    }
    files
}

/// Names as string literals (field names: no escapes), comma separated.
fn quoted(names: &[String]) -> String {
    names.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", ")
}

fn indent(text: &str) -> String {
    text.lines().map(|l| if l.is_empty() { "\n".to_string() } else { format!("    {l}\n") }).collect()
}

#[cfg(test)]
#[path = "api.test.rs"]
mod tests;
