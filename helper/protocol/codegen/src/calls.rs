//! Rust's `Command::key`, `Command::report`, `Notify::state`, `Notify::once` and the renumbering walks `calls_mut` / `tickets_mut` of `Command` and
//! `Notify`: a walk over the params message's own fields (absent writer tails stay absent): a
//! key is its declared fields' bytes, a renumbering edits the declared u64 fields and keeps every other byte.
use crate::{api::{Api, Entry}, model::{Body, Field, Kind, Scalar, camel}};

/// The message an entry carries (a command's params, a notification's type) and its fields.
fn message<'a>(api: &'a Api, e: &Entry) -> Option<(String, &'a [Field])> {
    let Some(Kind::Named(name)) = e.params.as_ref().map_or(e.kind.clone(), |p| Some(Kind::Named(p.clone()))) else { return None };
    let Body::Message(fields) = &api.defs.get(&name)?.body else { return None };
    Some((name, fields))
}

/// Statements reading `name`'s fields from `bytes`, each one's encoded span `bytes[at..end]` handed to `each`.
fn walk(g: &crate::rust::Gen, name: &str, fields: &[Field], each: impl Fn(&Field) -> String) -> String {
    let mut code = format!("let mut v = {}::default(); let mut c = messages::wire::Cursor::new(bytes); let mut out = Vec::new();", camel(name));
    for f in fields {
        code += &format!(" if c.more() {{ let at = bytes.len() - c.left(); {{ let c = &mut c; {} }} let end = bytes.len() - c.left(); {{ {} }} }}", g.field(f).1, each(f));
    }
    code
}

pub(crate) fn rust(api: &Api) -> String {
    let g = crate::rust::Gen::new(&api.defs);
    // A command's key, a notification's state and its once key alike: the declared fields' bytes, each in its order; a
    // union field's its variant's tag, whose `limit` is the lifetime (`life`). `value`: what an arm gives.
    let selected = |entries: &[Entry], which: fn(&Entry) -> Option<&Vec<String>>, value: &str| -> String {
        entries.iter().filter_map(|e| Some((e, which(e)?))).map(|(e, names)| {
            let (name, fields) = message(api, e).expect("declared fields are a message's");
            let code = walk(&g, &name, fields, |f| match &f.kind {
                _ if !names.contains(&f.name) => String::new(),
                Kind::Named(t) if let Some(Body::Union(variants)) = api.defs.get(t).map(|t| &t.body) => {
                    let limits: String = variants.iter().filter_map(|v| Some(format!("{} => Some({}),", v.id, v.limit?))).collect();
                    format!("let tag = messages::wire::Cursor::new(&bytes[at..end]).unsigned(0xffff)? as u16; out.extend(tag.to_le_bytes()); life = match tag {{ {limits} _ => None }};")
                }
                _ => "out.extend(&bytes[at..end]);".into(),
            });
            format!("({}, {}) => {{ let mut life: Option<u64> = None; {code} Some({value}) }},", e.part.0, e.id)
        }).collect()
    };
    let (keys, states) = (selected(&api.commands, |e| e.key.as_ref(), "out"), selected(&api.notifies, |e| e.state.as_ref(), "out"));
    let onces = selected(&api.notifies, |e| e.once.as_ref(), "(out, life)");
    let reports: String = api.commands.iter().filter(|e| e.report).map(|e| format!("({}, {}) => true,", e.part.0, e.id)).collect();
    let mut out = format!("#[allow(unused_mut, unused_variables, unused_assignments)]\nimpl Command {{\n    /// The declared last-one-wins key (its fields' bytes); None for a strict command or params that do not read.\n    pub fn key(part: u16, id: u16, bytes: &[u8]) -> Option<Vec<u8>> {{\n        match (part, id) {{ {keys} _ => None }}\n    }}\n    /// A state report: a keyed command the app sends as its UI state changes, which a replay never waits for.\n    pub fn report(part: u16, id: u16) -> bool {{\n        match (part, id) {{ {reports} _ => false }}\n    }}\n}}\n#[allow(unused_mut, unused_variables, unused_assignments)]\nimpl Notify {{\n    /// A whole state's object (its declared fields' bytes); None for a notification that is no state or data that does not read.\n    pub fn state(part: u16, id: u16, bytes: &[u8]) -> Option<Vec<u8>> {{\n        match (part, id) {{ {states} _ => None }}\n    }}\n    /// A once-notification's key (whose it is: its declared fields' bytes, a union field's variant) and its lifetime\n    /// (ms, that variant's `limit`; None: none); None for one that is no once-notification or data that does not read.\n    pub fn once(part: u16, id: u16, bytes: &[u8]) -> Option<(Vec<u8>, Option<u64>)> {{\n        match (part, id) {{ {onces} _ => None }}\n    }}\n}}\n");
    // Call numbers and journal tickets alike: the declared u64 fields renumbered, every other byte kept.
    let lists: [(&str, &str, fn(&Entry) -> &Vec<String>); 2] = [("calls_mut", "call-number", |e| &e.calls), ("tickets_mut", "journal ticket", |e| &e.tickets)];
    for (enumeration, entries) in [("Command", &api.commands), ("Notify", &api.notifies)] {
        for (method, what, list) in lists {
            let mut arms = String::new();
            for e in entries.iter().filter(|e| !list(e).is_empty()) {
                let (name, fields) = message(api, e).expect("renumbered fields are a message's");
                let code = walk(&g, &name, fields, |f| {
                    if !list(e).contains(&f.name) { return "out.extend(&bytes[at..end]);".into() }
                    let change = if method == "calls_mut" && e.calls_zero.contains(&f.name) { "if n == 0 { n } else { change(n) }" } else { "change(n)" };
                    let number = format!("let n = c.unsigned(u64::MAX.into())?; messages::wire::varint(&mut out, {change});");
                    let edit = match &f.kind {
                        Kind::Scalar(Scalar::U64) => number,
                        Kind::Optional(k) if **k == Kind::Scalar(Scalar::U64) => format!("let present = c.boolean()?; messages::wire::boolean(&mut out, present); if present {{ {number} }}"),
                        other => unreachable!("a renumbered field is a u64: {other:?}"),
                    };
                    format!("let bytes = &bytes[at..end]; let mut c = messages::wire::Cursor::new(bytes); {edit}")
                });
                arms += &format!("({}, {}) => {{ {code} out.extend(c.rest()); Some(out) }},", e.part.0, e.id);
            }
            out += &format!("#[allow(unused_mut, unused_variables, unused_assignments)]\nimpl {enumeration} {{\n    /// Renumber the declared {what} fields, retaining every other byte; None for data that does not read.\n    pub fn {method}(part: u16, id: u16, bytes: &[u8], change: &mut dyn FnMut(u64) -> u64) -> Option<Vec<u8>> {{\n        match (part, id) {{ {arms} _ => Some(bytes.to_vec()) }}\n    }}\n}}\n");
        }
    }
    out
}
