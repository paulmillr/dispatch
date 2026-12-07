//! The app's surface (spec "How protocol works?"): `Command`, one variant per part (a method name's first word), each
//! the part's methods with their params; `Notify`, one variant per part, each the part's methods with their outputs
//! (the methods' own output enums). A command's result type is its method's (`methods::<Method>`).

use crate::model::{Definitions, Method, camel};

/// Methods by part, in the order parts first appear: (part, [(the method's name within its part, method)]).
fn parts(methods: &[&Method]) -> Vec<(String, Vec<(String, Method)>)> {
    let mut parts: Vec<(String, Vec<(String, Method)>)> = Vec::new();
    for m in methods {
        let (part, name) = m.name.split_once('.').expect("a method's name is its part's word, a dot, then its own");
        let name = name.replace('.', "_");
        match parts.iter_mut().find(|(p, _)| p == part) {
            Some((_, list)) => list.push((name, (*m).clone())),
            None => parts.push((part.to_string(), vec![(name, (*m).clone())])),
        }
    }
    parts
}

pub fn rust(d: &Definitions) -> String {
    let all: Vec<&Method> = d.methods.iter().collect();
    let with: Vec<&Method> = d.methods.iter().filter(|m| !m.outputs.is_empty()).collect();
    let (mut out, mut module, mut ids, mut writes, mut reads) = (String::new(), String::new(), String::new(), String::new(), String::new());
    out += "/// The app's commands: one variant per part, each the part's methods with their params (spec \"How protocol works?\").\n#[derive(Clone, Debug, PartialEq)]\npub enum Command {\n";
    for (part, methods) in parts(&all) {
        let p = camel(&part);
        out += &format!("    {p}(command::{p}),\n");
        module += &format!("    #[derive(Clone, Debug, PartialEq)]\n    pub enum {p} {{\n");
        for (name, m) in &methods {
            let (v, params) = (camel(name), camel(&m.params));
            module += &format!("        {v}(super::{params}),\n");
            ids += &format!("            Self::{p}(command::{p}::{v}(_)) => {},\n", m.id);
            writes += &format!("            Self::{p}(command::{p}::{v}(v)) => v.write(out),\n");
            reads += &format!("            {} => Self::{p}(command::{p}::{v}({params}::decode(bytes)?)),\n", m.id);
        }
        module += "    }\n";
    }
    out += &format!("}}\n\n/// Each part's commands.\npub mod command {{\n{module}}}\n\nimpl Command {{\n    /// Its method's number.\n    pub fn method(&self) -> u16 {{\n        match self {{\n{ids}        }}\n    }}\n\n    /// Writes its params.\n    pub fn write(&self, out: &mut Vec<u8>) {{\n        match self {{\n{writes}        }}\n    }}\n\n    /// A command from its method's number and params; None for a method this version does not know or params that do not read.\n    pub fn read(method: u16, bytes: &[u8]) -> Option<Self> {{\n        Some(match method {{\n{reads}            _ => return None,\n        }})\n    }}\n}}\n\n");
    let (mut cases, mut module, mut reads) = (String::new(), String::new(), String::new());
    for (part, methods) in parts(&with) {
        let p = camel(&part);
        cases += &format!("    {p}(notify::{p}),\n");
        module += &format!("    #[derive(Clone, Debug, PartialEq)]\n    pub enum {p} {{\n");
        for (name, m) in &methods {
            let (v, ty) = (camel(name), camel(&m.name));
            module += &format!("        {v}(super::methods::{ty}Output),\n");
            reads += &format!("            {} => Self::{p}(notify::{p}::{v}(methods::{ty}::read_output(output, bytes)?)),\n", m.id);
        }
        module += "    }\n";
    }
    out += &format!("/// The app's notifications: one variant per part, each the part's methods with their outputs.\n#[derive(Clone, Debug, PartialEq)]\npub enum Notify {{\n{cases}}}\n\n/// Each part's notifications.\npub mod notify {{\n{module}}}\n\nimpl Notify {{\n    /// A notification from its method's number, output id and data; None for one this version does not know or data that does not read.\n    pub fn read(method: u16, output: u16, bytes: &[u8]) -> Option<Self> {{\n        Some(match method {{\n{reads}            _ => return None,\n        }})\n    }}\n}}\n");
    out
}
