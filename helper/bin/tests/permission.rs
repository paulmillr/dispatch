//! The runtime policy itself, independent of process/PTY ownership.
#[path = "../src/parts/permission/policy.rs"]
mod policy;
use messages::api::{self, Call, commands, permission_capability_names as cap};
use std::{cell::RefCell, collections::BTreeSet, rc::Rc};

#[test]
fn upstream_method_table_and_grant_semantics_are_preserved() {
    let cases = [
        ("hello", ""), ("echo", ""), ("permissions.reduce", ""),
        ("plugins.reset", cap::STATS_SAMPLE),
        ("files.text", cap::FILE_TEXT), ("files.read", cap::FILE_TEXT),
        ("files.list", cap::FILE_TEXT), ("files.summary", cap::FILE_TEXT),
        ("files.pack", cap::FILE_TEXT), ("files.pack.drop", cap::FILE_TEXT),
        ("files.write", cap::FILE_WRITE), ("files.unpack.open", cap::FILE_WRITE),
        ("files.unpack.write", cap::FILE_WRITE), ("files.unpack.close", cap::FILE_WRITE),
        ("files.branch", cap::GIT_READ), ("files.git", cap::GIT_READ),
        ("installation.install", cap::HOOKS_CONFIGURE), ("installation.audit", cap::HOOKS_CONFIGURE),
        ("terminals.keys", cap::AGENT_SUBMIT), ("chat.open", cap::AGENT_INSPECT),
        ("chat.state", cap::AGENT_INSPECT), ("chat.page", cap::AGENT_INSPECT),
        ("chat.models", cap::AGENT_INSPECT), ("chat.settings", cap::AGENT_INSPECT),
        ("chat.tools", cap::AGENT_INSPECT), ("queue.list", cap::AGENT_INSPECT),
        ("launches.list", cap::AGENT_INSPECT), ("chat.list", cap::AGENT_INSPECT),
        ("projects.recent", cap::AGENT_INSPECT), ("attachments.read", cap::AGENT_INSPECT),
        ("attachments.put", cap::AGENT_SUBMIT), ("stats.future", cap::STATS_SAMPLE),
        ("chat.send", cap::AGENT_SUBMIT), ("queue.send", cap::AGENT_SUBMIT),
        ("interactions.answer", cap::AGENT_SUBMIT), ("backend.future", cap::BACKEND_REGISTER),
    ];
    assert_eq!(cases.map(|(method, _)| policy::required(method)), cases.map(|(_, capability)| capability));
    assert_eq!(policy::plugin_required("unknown"), cap::STATS_SAMPLE);
    for capability in cap::ALL.iter().copied().chain(["", "future.capability"]) {
        let full = Rc::new(RefCell::new(None));
        let empty = Rc::new(RefCell::new(Some(BTreeSet::new())));
        let exact = Rc::new(RefCell::new(Some(BTreeSet::from([capability.to_owned()]))));
        assert_eq!([policy::permits(&full, capability), policy::permits(&empty, capability), policy::permits(&exact, capability)], [true, capability.is_empty(), true]);
    }
}

#[test]
fn every_current_command_uses_a_declared_upstream_capability() {
    for &(part, id, _, _) in api::SCHEMA.commands {
        assert!(api::Command::read(part, id, &[]).is_some(), "command {part}/{id} needs a complete default payload");
        let capability = policy::capability(part, id, &[], false);
        assert!(capability.is_empty() || cap::ALL.contains(&capability), "command {part}/{id}: {capability}");
    }
}

#[test]
fn udp_open_is_the_only_new_grant_and_close_stays_available() {
    let denied = Rc::new(RefCell::new(Some(BTreeSet::new())));
    let allowed = Rc::new(RefCell::new(Some(BTreeSet::from([cap::UDP.to_owned()]))));
    let open = policy::capability(commands::UdpOpen::PART, commands::UdpOpen::ID, &api::UdpOpenParams::default().encoded(), false);
    let close = policy::capability(commands::UdpClose::PART, commands::UdpClose::ID, &api::UdpCloseParams::default().encoded(), false);
    assert_eq!((open, close, policy::permits(&denied, open), policy::permits(&allowed, open), policy::permits(&denied, close)), (cap::UDP, "", false, true, true));
    let full = cap::ALL.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
    let narrowed = full.iter().filter(|name| name.as_str() != cap::UDP).cloned().collect::<Vec<_>>();
    assert_eq!([None, Some(false), Some(true)].map(|requested| (policy::pipe(&full, requested), policy::pipe(&narrowed, requested))), [(None, Some(true)), (Some(false), Some(true)), (Some(true), Some(true))]);
}
