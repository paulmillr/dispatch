//! Extract a native topology with three or more terminals. Pass the replay corpus.
//! Keep numeric identity, parent relationships, layout and order; normalize presentation/process metadata.
use dispatch::wire::{Kind, Received};
use helper::{carried::old::Old, replays};
use std::{io::{self, Write}, path::Path};

fn main() -> io::Result<()> {
    let input = std::env::args().nth(1).expect("corpus directory");
    let input = Path::new(&input);
    for recording in replays::recordings(input)? {
        let mut sample = None;
        replays::read(&recording.path, |message| {
            if sample.is_some() || message.kind != Kind::Notify { return; }
            let Some(Received::Value(value)) = message.value else { return };
            let root = value.root();
            if root.get("method").and_then(dispatch::json::Data::string) != Some("topology") { return; }
            let Some(params) = root.get("params") else { return };
            let mut params = Old::from(params);
            let Some(Old::List(nodes)) = params.get("nodes") else { return };
            if !nodes.iter().any(|n| n.get("key") == Some(&Old::Text("native".into()))) { return; }
            let ids: Vec<_> = nodes.iter().filter(|n| n.get("kind") == Some(&Old::Text("terminal".into())))
                .map(|n| n.get("id").unwrap().clone()).collect();
            if ids.len() < 3 { return; }
            if let Old::Map(fields) = &mut params {
                if let Some((_, Old::List(nodes))) = fields.iter_mut().find(|(k, _)| k == "nodes") {
                    for node in nodes {
                        if let Old::Map(fields) = node {
                            for (name, value) in fields {
                                *value = match name.as_str() {
                                    "name" => Old::Text("terminal".into()), "cwd" => Old::Text("/".into()),
                                    "tty" | "agent" => Old::Null, _ => continue,
                                };
                            }
                        }
                    }
                }
            }
            sample = Some(Old::Map(vec![
                ("record".into(), Old::Unsigned(message.record)),
                ("params".into(), params), ("order".into(), Old::List(ids)),
            ]));
        })?;
        if let Some(sample) = sample {
            eprintln!("{}", recording.path.strip_prefix(input).unwrap().display());
            io::stdout().write_all(&dispatch::json::write(&sample.data()).unwrap())?;
            io::stdout().write_all(b"\n")?;
            return Ok(());
        }
    }
    Err(io::Error::other("no native topology with three terminals"))
}
