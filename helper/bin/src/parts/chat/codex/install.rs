//! Append-only Codex hook edits. Existing handler indices are part of Codex's trust identity.
use codegen::json::Json;
use std::{collections::BTreeSet, io};

/// Native App Server events own lifecycle and compaction; only these still require hooks.
pub const EVENTS: [&str; 3] = ["PermissionRequest", "SubagentStart", "SubagentStop"];

fn unique(value: &Json) -> bool {
    match value {
        Json::Object(fields) => {
            let mut seen = BTreeSet::new();
            fields.iter().all(|(key,value)| seen.insert(key) && unique(value))
        }
        Json::List(values) => values.iter().all(unique),
        _ => true,
    }
}
fn valid(group: &Json) -> bool {
    matches!(group,Json::Object(_))
        && group.get("matcher").is_none_or(|v| matches!(v,Json::Null|Json::Text(_)))
        && group.get("hooks").and_then(Json::list).is_some_and(|handlers| handlers.iter().all(|handler| {
            let kind = handler.get("type").and_then(Json::text);
            matches!(handler,Json::Object(_)) && kind.is_some_and(|s| !s.is_empty())
                && (kind != Some("command") || handler.get("command").and_then(Json::text).is_some())
                && handler.get("timeout").is_none_or(|v| matches!(v,Json::Null) || match v { Json::Number(n) => *n>0, Json::Decimal(n) => n.parse::<u64>().is_ok_and(|n|n>0), _ => false })
                && handler.get("async").is_none_or(|v| matches!(v,Json::Bool(_)))
        }))
}
fn sorted(value: &mut Json) {
    match value {
        Json::Object(fields) => { fields.sort_by(|a,b|a.0.cmp(&b.0)); for (_,value) in fields { sorted(value) } }
        Json::List(values) => { for value in values { sorted(value) } }
        _ => {},
    }
}

/// None means the file already installs every event; bool preserves the existing permission opt-in.
/// The caller must perform its identity-checked filesystem read/write, retaining this planner's exact preimage.
pub fn plan(before: Option<&[u8]>, command: &str) -> io::Result<(Option<Vec<u8>>, bool)> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData,"Invalid agent hook configuration");
    if command.is_empty() || command.len()>4096 || command.chars().any(char::is_control) { return Err(invalid()) }
    let mut root = match before {
        Some(bytes) if bytes.len()<=1_048_576 => Json::parse(std::str::from_utf8(bytes).map_err(|_|invalid())?).map_err(|_|invalid())?,
        Some(_) => return Err(invalid()),
        None => Json::Object(Vec::new()),
    };
    if !unique(&root) { return Err(invalid()) }
    let Json::Object(fields) = &mut root else { return Err(invalid()) };
    let mut hooks = match fields.iter().find(|(key,_)|key=="hooks") {
        Some((_,Json::Object(events))) => events.clone(), Some(_) => return Err(invalid()), None => Vec::new(),
    };
    for (_,groups) in &hooks {
        if !groups.list().is_some_and(|groups|groups.iter().all(valid)) { return Err(invalid()) }
    }
    let installed = |event:&str| hooks.iter().find(|(key,_)|key==event).and_then(|(_,v)|v.list()).is_some_and(|groups|groups.iter().any(|group| {
        group.get("matcher").is_none_or(|v|matches!(v,Json::Null))
            && group.get("hooks").and_then(Json::list).is_some_and(|handlers|handlers.iter().any(|handler| {
                handler.get("type").and_then(Json::text)==Some("command")
                    && handler.get("command").and_then(Json::text)==Some(command)
                    && handler.get("async").is_none_or(|v|matches!(v,Json::Bool(false)))
            }))
    }));
    let opted = installed("PermissionRequest");
    let missing:Vec<_> = EVENTS.into_iter().filter(|event|!installed(event)).collect();
    if missing.is_empty() { return Ok((None,opted)) }
    for event in missing {
        let group = Json::Object(vec![("hooks".into(),Json::List(vec![Json::Object(vec![
            ("command".into(),Json::Text(command.into())),("timeout".into(),Json::Number(if event=="PermissionRequest" {60}else{3})),
            ("type".into(),Json::Text("command".into())),
        ])]))]);
        match hooks.iter_mut().find(|(key,_)|key==event) {
            Some((_,Json::List(groups))) => groups.push(group),
            None => hooks.push((event.into(),Json::List(vec![group]))),
            _ => unreachable!("all native hook groups were validated"),
        }
    }
    fields.retain(|(key,_)|key!="hooks");
    fields.push(("hooks".into(),Json::Object(hooks)));
    sorted(&mut root);
    let mut bytes=root.write().into_bytes();bytes.push(b'\n');
    Ok((Some(bytes),opted))
}

#[cfg(test)]
mod tests {
    use super::*;
    const COMMAND: &str = "'/home/sam/.dispatch/bin/dispatch-helper' hook codex";

    #[test]
    fn a_fresh_install_contains_only_the_supported_hooks() {
        let (after, installed) = plan(None, COMMAND).unwrap();
        assert!(!installed);
        let bytes = after.unwrap();
        let document = Json::parse(std::str::from_utf8(&bytes).unwrap()).unwrap();
        let Json::Object(events) = document.get("hooks").unwrap() else { panic!("hook object") };
        assert_eq!(events.iter().map(|(event, _)| event.as_str()).collect::<Vec<_>>(), EVENTS);
        for (_, groups) in events {
            let handler = groups.list().unwrap()[0].get("hooks").unwrap().list().unwrap()[0].clone();
            assert_eq!(handler.get("command").and_then(Json::text), Some(COMMAND));
        }
        assert_eq!(plan(Some(&bytes), COMMAND).unwrap(), (None, true));
    }

    #[test]
    fn installing_preserves_other_handlers_and_settings() {
        let before = br#"{"description":"Sam's hooks","hooks":{"Stop":[{"hooks":[{"type":"command","command":"notify","timeout":7}]}],"PermissionRequest":[{"matcher":"Bash","hooks":[{"type":"command","command":"review"}]}]}}"#;
        let (after, _) = plan(Some(before), COMMAND).unwrap();
        let bytes = after.unwrap();
        let document = Json::parse(std::str::from_utf8(&bytes).unwrap()).unwrap();
        assert_eq!(document.get("description").and_then(Json::text), Some("Sam's hooks"));
        let hooks = document.get("hooks").unwrap();
        let stop = hooks.get("Stop").unwrap().list().unwrap();
        assert_eq!(stop.len(), 1);
        let handlers = stop[0].get("hooks").unwrap().list().unwrap();
        assert_eq!(handlers.len(), 1);
        assert_eq!(handlers[0].get("command").and_then(Json::text), Some("notify"));
        assert_eq!(handlers[0].get("type").and_then(Json::text), Some("command"));
        assert_eq!(handlers[0].get("timeout").and_then(Json::number), Some(7));
        let groups = hooks.get("PermissionRequest").unwrap().list().unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].get("matcher").and_then(Json::text), Some("Bash"));
        assert_eq!(plan(Some(&bytes), COMMAND).unwrap(), (None, true));
    }
}
