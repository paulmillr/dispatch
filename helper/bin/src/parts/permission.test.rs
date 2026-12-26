use super::*;
use messages::api::{commands, Envelope, EnvelopeNotify, EnvelopeResult, Outcome, PermissionGrant, StatsGetParams};

#[test]
fn local_is_unrestricted_and_remote_starts_with_no_features() {
    let local: Grants = Default::default();
    let remote = std::rc::Rc::new(std::cell::RefCell::new(Some(BTreeSet::new())));
    assert_eq!([permits(&local, "stats.sample"), permits(&remote, "stats.sample"), permits(&remote, "")], [true, false, true]);
}

#[test]
fn the_old_feature_table_is_preserved() {
    let methods = ["stats.sample", "stats.processes", "files.read", "files.list", "files.write", "files.git", "installation.audit", "chat.open", "queue.edit", "terminals.keys"];
    assert_eq!(methods.map(required), ["stats.sample", "stats.sample", "file.text", "file.text", "file.write", "git.read", "hooks.configure", "agent.inspect", "agent.submit", "agent.submit"]);
    let grants = std::rc::Rc::new(std::cell::RefCell::new(Some(BTreeSet::from(["stats.sample".into(), "tmux.pane".into()]))));
    assert_eq!(["stats.sample", "tmux.pane", "file.text", "file.write", "git.read", "hooks.configure", "agent.inspect"].map(|c| permits(&grants, c)), [true, true, false, false, false, false, false]);
}

#[test]
fn dispatch_uses_the_same_capabilities() {
    let grants = std::rc::Rc::new(std::cell::RefCell::new(Some(BTreeSet::from(["stats.sample".into()]))));
    let stats = commands::StatsGet::ID;
    assert_eq!([
        allowed(&grants, commands::StatsGet::PART, stats, &StatsGetParams {}.encoded()),
        allowed(&grants, commands::FilesRead::PART, commands::FilesRead::ID, &messages::api::FilesReadParams::default().encoded()),
        allowed(&grants, commands::PermissionSet::PART, commands::PermissionSet::ID, &PermissionGrant::default().encoded()),
    ], [true, false, true]);
}

#[test]
fn an_empty_grant_passes_terminal_notifications_and_holds_mux_ones() {
    // The admission half of the old "an empty grant keeps the session's own terminal and transport" was removed by
    // 62042bca (only the part's own viewer terminal bypasses grants: surface's login-terminal test) and 27171223 (udp.open is granted).
    let empty = std::rc::Rc::new(std::cell::RefCell::new(Some(BTreeSet::new())));
    let notify = |part| Envelope::Notify(EnvelopeNotify { route: 0, part, notify: 0, data: Vec::new() });
    let none = Default::default();
    assert_eq!([notified(&empty, &none, &notify(commands::PtyOpen::PART)), notified(&empty, &none, &notify(commands::MuxOpen::PART))], [true, false]);
}

/// An attachment's read is admitted by attachments.read (agent.inspect), not files.read: its object's chunks are heard
/// under that grant (process attachments test), and no other files object is.
#[test]
fn an_attachment_reads_object_is_heard_under_its_reads_grant_only() {
    let agent = std::rc::Rc::new(std::cell::RefCell::new(Some(BTreeSet::from(["agent.inspect".to_owned()]))));
    let chunk = |object| { let n = messages::api::Notify::Files(messages::api::notify::Files::Chunk(messages::api::StateChunk { object, index: 0, data: vec![1] }));
        let (part, notify) = n.id(); Envelope::Notify(EnvelopeNotify { route: 0, part, notify, data: n.encoded() }) };
    let objects = std::collections::BTreeMap::from([((commands::FilesRead::PART, 40), "agent.inspect")]);
    assert_eq!([notified(&agent, &objects, &chunk(40)), notified(&agent, &objects, &chunk(41)), notified(&agent, &Default::default(), &chunk(40))], [true, false, false]);
}

#[test]
fn permission_set_restores_authorized_features_within_an_epoch() {
    if isolation::isolated() { return; }
    let mut parts = crate::parts::all(crate::ssh::Provider::default(), crate::surface::Peer::Ssh).unwrap();
    let at = parts.iter().position(|p| p.id() == commands::PermissionSet::PART).expect("permission registered");
    // A grant change is answered after the reactor's reduction (cancel, release) has run over its parts.
    let mut reactor = crate::surface::Reactor::new(vec![parts.remove(at)], crate::surface::Peer::Ssh);
    let steps = [
        (vec!["stats.sample", "tmux.pane"], vec!["stats.sample", "tmux.pane"]),
        (vec!["stats.sample"], vec!["stats.sample"]),
        // A feature granted at login can be enabled again. New capabilities still require authentication.
        (vec!["stats.sample", "tmux.pane"], vec!["stats.sample", "tmux.pane"]),
        (vec!["stats.sample", "file.text", "file.write"], vec!["stats.sample"]),
        (vec![], vec![]),
    ];
    for (call, (requested, expected)) in steps.into_iter().enumerate() {
        let grant = PermissionGrant { capabilities: requested.into_iter().map(String::from).collect() };
        let effective = PermissionGrant { capabilities: expected.into_iter().map(String::from).collect() };
        let mut calls = vec![Envelope::Call(api::EnvelopeCall { route: 0, call: call as u64, part: commands::PermissionSet::PART, command: commands::PermissionSet::ID, params: grant.encoded() })];
        let mut got = Vec::new();
        for _ in 0..1000 {
            let ready = vec![(false, false); reactor.descriptors().len()];
            got.extend(reactor.step(0, std::mem::take(&mut calls), &ready, |_| usize::MAX).unwrap());
            if got.iter().any(|e| matches!(e, Envelope::Result(r) if r.call == call as u64)) { break }
        }
        assert_eq!(got, vec![
            Envelope::Notify(EnvelopeNotify { route: 0, part: commands::PermissionSet::PART, notify: 0, data: effective.encoded() }),
            Envelope::Result(EnvelopeResult { route: 0, call: call as u64, outcome: Outcome::Ok(effective.encoded()) }),
        ]);
    }
    // After an authenticated new epoch (`restarted`), a fresh ceiling can be established.
    reactor.restarted(None);
    let fresh = PermissionGrant { capabilities: vec!["file.text".into(), "file.write".into()] };
    let mut calls = vec![Envelope::Call(api::EnvelopeCall { route: 0, call: 10, part: commands::PermissionSet::PART, command: commands::PermissionSet::ID, params: fresh.encoded() })];
    let mut got = Vec::new();
    for _ in 0..1000 {
        let ready = vec![(false, false); reactor.descriptors().len()];
        got.extend(reactor.step(0, std::mem::take(&mut calls), &ready, |_| usize::MAX).unwrap());
        if got.iter().any(|e| matches!(e, Envelope::Result(r) if r.call == 10)) { break }
    }
    assert_eq!(got, vec![
        Envelope::Notify(EnvelopeNotify { route: 0, part: commands::PermissionSet::PART, notify: 0, data: fresh.encoded() }),
        Envelope::Result(EnvelopeResult { route: 0, call: 10, outcome: Outcome::Ok(fresh.encoded()) }),
    ]);
    reactor.end(0);
    parts.iter_mut().for_each(|p| p.end(0));
}

#[test]
fn chat_side_and_queue_require_their_own_capabilities() {
    use crate::parts::permission::policy::capability;
    use messages::api::permission_capability_names as cap;
    let side = api::Command::Chat(api::command::Chat::Side(api::ChatSideParams::default()));
    let queue_add = api::Command::Chat(api::command::Chat::QueueAdd(api::ChatQueueAddParams::default()));
    let queue_send = api::Command::Chat(api::command::Chat::QueueSend(api::ChatQueueSendParams::default()));
    let cap_of = |c: &api::Command| {
        let (part, id) = c.id();
        capability(part, id, &c.encoded(), false)
    };
    assert_eq!(cap_of(&side), cap::AGENT_SIDE);
    assert_eq!(cap_of(&queue_add), cap::AGENT_QUEUE);
    assert_eq!(cap_of(&queue_send), cap::AGENT_QUEUE);
}

#[test]
fn permission_login_ceiling_and_epoch_reset() {
    use crate::parts::Part;
    let mut part = Permission::new(crate::parts::helper::Helper::fixture(false), crate::surface::Peer::Ssh).unwrap();
    let grants = part.grants.clone();
    let mut out = crate::surface::Out::default();
    let set = |part: &mut Permission, call: u64, caps: &[&str], out: &mut crate::surface::Out| {
        let params = PermissionGrant { capabilities: caps.iter().map(|s| (*s).into()).collect() }.encoded();
        part.call(call, commands::PermissionSet::ID, &params, 0, out);
        assert!(part.reduction().is_some());
        part.reduced(call, Ok(()), 0, out);
    };
    set(&mut part, 1, &["file.text", "file.write"], &mut out);
    assert_eq!(*grants.borrow(), Some(BTreeSet::from(["file.text".into(), "file.write".into()])));
    // Disable writing without changing the login ceiling.
    set(&mut part, 2, &["file.text"], &mut out);
    assert_eq!(*grants.borrow(), Some(BTreeSet::from(["file.text".into()])));
    // A restoration cancelled while the previous grant is draining cannot silently enable writes.
    let params = PermissionGrant { capabilities: vec!["file.text".into(), "file.write".into()] }.encoded();
    part.call(5, commands::PermissionSet::ID, &params, 0, &mut out);
    assert!(part.reduction().is_some());
    assert!(part.cancel(5, 0, &mut out));
    part.reduced(5, Ok(()), 0, &mut out);
    assert_eq!(*grants.borrow(), Some(BTreeSet::from(["file.text".into()])));
    // Restore writing. The login never authorized shell.lifecycle.
    set(&mut part, 3, &["file.text", "file.write", "shell.lifecycle"], &mut out);
    assert_eq!(*grants.borrow(), Some(BTreeSet::from(["file.text".into(), "file.write".into()])));
    // After an authenticated epoch restart, a fresh ceiling can be set.
    part.restarted(None);
    set(&mut part, 4, &["file.text", "file.write"], &mut out);
    assert_eq!(*grants.borrow(), Some(BTreeSet::from(["file.text".into(), "file.write".into()])));
}

#[test]
fn consent_uses_the_whole_configuration_and_keeps_order() {
    let scope = messages::api::SshDestination { executable: "/usr/bin/ssh".into(), destination: "fixture".into(), ..Default::default() };
    let original = "hostname fixture\nuser test\nport 22";
    let expected = messages::api::SshDestination { account: Some("test".into()), configuration_fingerprint: Some("8ef0dd64c5bc39f7e38de2a758c08a183f4f3638454acae5c97815509958e076".into()), ..scope.clone() };
    assert_eq!(consent(&scope, original), Some(expected.clone()));
    let variants = [format!("{original}\nidentityfile first"), format!("{original}\nidentityfile second"), format!("{original}\nidentityfile first\nidentityfile second"), format!("{original}\nidentityfile second\nidentityfile first")];
    let scopes: BTreeSet<_> = variants.iter().map(|v| consent(&scope, v).unwrap().configuration_fingerprint).collect();
    assert_eq!(scopes.len(), variants.len());
    assert_eq!([consent(&scope, "user test\nuser other"), consent(&scope, "hostname fixture"), consent(&messages::api::SshDestination { executable: "ssh".into(), ..scope.clone() }, original)], [None, None, None]);
}

#[test]
fn wrapper_consent_survives_rechecking_the_same_ssh_options() {
    // A live host's New plain space reuses the wrapper's consent with its original SSH options.
    let options = ["-F", "/dev/null", "-o", "User=fixture", "-o", "RemoteCommand=none", "-o", "ClearAllForwardings=yes"];
    let output = std::process::Command::new("/usr/bin/ssh")
        .args(["-G", "-o", "ClearAllForwardings=no"]).args(options).arg("fixture").output().unwrap();
    assert!(output.status.success(), "SSH configuration query failed: {:?}", output.stderr);
    let scope = api::SshDestination { executable: "/usr/bin/ssh".into(), destination: "fixture".into(), ..Default::default() };
    let consent = consent(&scope, &String::from_utf8(output.stdout).unwrap()).unwrap();
    let mut params = api::SshOpenParams { destination: "fixture".into(), scope: Some(consent),
        transport: api::SshTransport::Openssh(Default::default()), ..Default::default() };
    if let api::SshTransport::Openssh(transport) = &mut params.transport {
        transport.command = std::iter::once("/usr/bin/ssh").chain(options).map(String::from).collect();
    }
    let stop = crate::ssh::Stop(Vec::new());
    let provider = crate::ssh::Provider::default();
    let unchanged = ssh::recheck_in(&params, &stop, &provider, &Default::default(), None);
    if let api::SshTransport::Openssh(transport) = &mut params.transport {
        *transport.command.iter_mut().find(|option| option.as_str() == "User=fixture").unwrap() = "User=changed".into();
    }
    let changed = ssh::recheck_in(&params, &stop, &provider, &Default::default(), None);
    assert!(changed.is_err(), "A changed SSH account must still invalidate consent");
    assert!(unchanged.is_ok(), "Unchanged wrapper SSH options must keep consent: {unchanged:?}");
}

#[test]
fn consent_rejects_configurations_the_old_wrapper_cannot_safely_wrap() {
    let scope = messages::api::SshDestination { executable: "/usr/bin/ssh".into(), destination: "fixture".into(), ..Default::default() };
    for (key, allowed, denied) in [("controlmaster", "no", "auto"), ("controlpath", "none", "/socket"), ("controlpersist", "0", "yes"), ("remotecommand", "none", "command"), ("sessiontype", "default", "none"), ("stdinnull", "no", "yes"), ("forkafterauthentication", "no", "yes"), ("requesttty", "auto", "no")] {
        assert!(consent(&scope, &format!("hostname fixture\nuser test\n{key} {allowed}\n")).is_some());
        assert_eq!(consent(&scope, &format!("hostname fixture\nuser test\n{key} {denied}\n")), None);
    }
    assert_eq!(consent(&scope, "user test"), None);
}

#[test]
fn no_grant_asks_and_cancel_ordinary_and_selected_features_stay_distinct() {
    use std::{io, os::fd::AsRawFd, os::unix::net::UnixStream};
    use messages::api::{PermissionDecision, PermissionRequest, SshDestination, SshOpenParams};
    for capabilities in [None, Some(vec![]), Some(vec!["stats.sample".to_string(), "tmux.pane".to_string()])] {
        let scope = SshDestination { executable: "/usr/bin/ssh".into(), destination: "fixture".into(), account: Some("user".into()), configuration_fingerprint: Some("resolved configuration".into()), options: Vec::new() };
        let mut params = SshOpenParams { destination: "fixture".into(), scope: Some(scope.clone()), ..Default::default() };
        let (wake, woken) = UnixStream::pair().unwrap();
        let ask = crate::ssh::Ask::new(7, Some(wake));
        let worker = ask.clone();
        let done = std::thread::spawn(move || ssh::choose(&mut params, &worker, &crate::ssh::Stop::default(), &crate::ssh::Provider::default()).map_err(|e| e.kind()));
        crate::io::wait(&[(woken.as_raw_fd(), false)], Some(10_000));
        assert_eq!(ask.take(), vec![Envelope::Call(api::EnvelopeCall { route: 0, call: 0, part: commands::PermissionAsk::PART, command: commands::PermissionAsk::ID, params: PermissionRequest { scope, parent: 7 }.encoded() })]);
        let choice = PermissionDecision { capabilities: capabilities.clone() };
        ask.answer(EnvelopeResult { route: 0, call: 0, outcome: Outcome::Ok(choice.encoded()) });
        let expected = match capabilities { None => Err(io::ErrorKind::Interrupted), Some(v) => Ok(v) };
        assert_eq!(done.join().unwrap(), expected);
    }
}

#[test]
fn no_stats_permission_has_no_collection_deadline() {
    if isolation::isolated() { return; }
    let mut parts = crate::parts::all(crate::ssh::Provider::default(), crate::surface::Peer::Ssh).unwrap();
    let at = parts.iter().position(|p| p.id() == commands::StatsGet::PART).unwrap();
    let mut out = crate::surface::Out::default();
    parts[at].step(0, &[], &mut out).unwrap();
    assert_eq!((parts[at].deadline(0), out.envelopes), (None, vec![]));
    parts.iter_mut().for_each(|p| p.end(0));
}

#[test]
fn a_granted_native_shell_becomes_discoverable() {
    if isolation::isolated() { return; }
    let mut reactor = crate::surface::Reactor::new(crate::parts::all(crate::ssh::Provider::default(), crate::surface::Peer::Ssh).unwrap(), crate::surface::Peer::Ssh);
    let grant = PermissionGrant { capabilities: vec!["shell.lifecycle".into()] };
    // The first step finishes the empty-grant startup; mux.open is admitted once the grant change is answered.
    let mut calls = vec![Envelope::Call(api::EnvelopeCall { route: 0, call: 1, part: commands::PermissionSet::PART, command: commands::PermissionSet::ID, params: grant.encoded() })];
    let (mut kinds, mut ready, mut opened) = (Vec::new(), vec![(false, false); reactor.descriptors().len()], false);
    for _ in 0..1000 {
        for envelope in reactor.step(0, std::mem::take(&mut calls), &ready, |_| usize::MAX).unwrap() {
            if let Envelope::Notify(n) = &envelope && let Some(api::Notify::Mux(notify::Mux::Backends(value))) = api::Notify::read(n.part, n.notify, &n.data) {
                kinds = value.backends.backends.into_iter().map(|b| b.kind).collect();
            }
            if let Envelope::Result(r) = &envelope && r.call == 1 && !opened {
                opened = true;
                calls.push(Envelope::Call(api::EnvelopeCall { route: 0, call: 2, part: commands::MuxOpen::PART, command: commands::MuxOpen::ID, params: api::MuxOpenParams { features: None, object: 1, key: api::MuxKey::Backends }.encoded() }));
            }
        }
        if kinds.contains(&api::MuxKind::NATIVE) { break }
        let fds: Vec<_> = reactor.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect();
        ready = crate::io::wait_on(&fds, Some(10));
    }
    // Its native terminals' owners close asynchronously, on the same descriptor clock.
    let mut ready = Vec::new();
    for _ in 0..1000 {
        if reactor.close(crate::parts::Close::End, 0, &ready).unwrap().0 { break }
        let fds: Vec<_> = reactor.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect();
        ready = crate::io::wait_on(&fds, Some(10));
    }
    reactor.end(0);
    assert_eq!(kinds, vec![api::MuxKind::NATIVE]);
}

#[test]
fn revocation_keeps_cleanup_but_denies_new_work() {
    let empty = std::rc::Rc::new(std::cell::RefCell::new(Some(BTreeSet::new())));
    let calls = [
        (commands::MuxClose::PART, commands::MuxClose::ID, api::MuxCloseParams { object: 9 }.encoded()),
        (commands::ChatClose::PART, commands::ChatClose::ID, api::ChatCloseParams { object: 9 }.encoded()),
        (commands::SshClose::PART, commands::SshClose::ID, api::SshRoute { route: 1, ..Default::default() }.encoded()),
        (commands::MuxOpen::PART, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 9, key: api::MuxKey::Backends }.encoded()),
        (commands::ChatOpen::PART, commands::ChatOpen::ID, api::ChatOpenParams::default().encoded()),
        (commands::SshOpen::PART, commands::SshOpen::ID, api::SshOpenParams::default().encoded()),
        (commands::MuxKill::PART, commands::MuxKill::ID, api::MuxKillParams::default().encoded()),
        (commands::ChatSend::PART, commands::ChatSend::ID, api::ChatSendParams::default().encoded()),
    ];
    assert_eq!(calls.map(|(part, command, params)| allowed(&empty, part, command, &params)), [true, true, true, false, false, false, false, false]);
}

/// One close rule for every kind: closing needs no grant (cleanup survives revocation), but only what this client
/// owns; another's (here: never opened) object is refused with or without the shell and agent grants.
#[test]
fn a_close_of_an_object_this_client_does_not_own_is_denied() {
    if isolation::isolated() { return; }
    let mut reactor = crate::surface::Reactor::new(crate::parts::all(crate::ssh::Provider::default(), crate::surface::Peer::Ssh).unwrap(), crate::surface::Peer::Ssh);
    let call = |call, part, command, params| Envelope::Call(api::EnvelopeCall { route: 0, call, part, command, params });
    let closes = |first: u64| vec![
        call(first, commands::MuxClose::PART, commands::MuxClose::ID, api::MuxCloseParams { object: 9 }.encoded()),
        call(first + 1, commands::ChatClose::PART, commands::ChatClose::ID, api::ChatCloseParams { object: 9 }.encoded()),
        call(first + 2, commands::SshClose::PART, commands::SshClose::ID, api::SshRoute { route: 9, ..Default::default() }.encoded()),
        call(first + 3, commands::PtyClose::PART, commands::PtyClose::ID, api::PtyCloseParams { object: 9 }.encoded()),
    ];
    let grant = PermissionGrant { capabilities: vec!["agent.inspect".into(), "agent.submit".into(), "shell.lifecycle".into()] };
    let mut calls = closes(1);
    calls.push(call(5, commands::PermissionSet::PART, commands::PermissionSet::ID, grant.encoded()));
    let (mut results, mut ready) = (Vec::new(), vec![(false, false); reactor.descriptors().len()]);
    for _ in 0..1000 {
        for envelope in reactor.step(0, std::mem::take(&mut calls), &ready, |_| usize::MAX).unwrap() {
            let Envelope::Result(r) = envelope else { continue };
            if r.call == 5 { calls = closes(6) } else { results.push((r.call, r.outcome)) }
        }
        if results.len() == 8 { break }
        let fds: Vec<_> = reactor.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect();
        ready = crate::io::wait_on(&fds, Some(10));
    }
    let mut ready = Vec::new();
    for _ in 0..1000 {
        if reactor.close(crate::parts::Close::End, 0, &ready).unwrap().0 { break }
        let fds: Vec<_> = reactor.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect();
        ready = crate::io::wait_on(&fds, Some(10));
    }
    reactor.end(0);
    results.sort_by_key(|(call, _)| *call);
    let denied = Outcome::Error("permission_denied: this connection does not own that object".into());
    assert_eq!(results, [1, 2, 3, 4, 6, 7, 8, 9].map(|call| (call, denied.clone())));
}

#[test]
fn cleanup_object_numbers_belong_to_the_callers_link() {
    let mut table = crate::relay::Table::<()>::default();
    let call = |command, params| api::EnvelopeCall { route: 0, call: 1, part: commands::MuxOpen::PART, command, params };
    let open = call(commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 9, key: api::MuxKey::Backends }.encoded());
    let first = table.send(10, (), Envelope::Call(open.clone())).unwrap().unwrap();
    let second = table.send(20, (), Envelope::Call(open)).unwrap().unwrap();
    let close = api::EnvelopeCall { call: 2, ..call(commands::MuxClose::ID, api::MuxCloseParams { object: 9 }.encoded()) };
    let closed = table.send(20, (), Envelope::Call(close)).unwrap().unwrap();
    assert_eq!([first, second, closed], [
        Envelope::Call(api::EnvelopeCall { call: 1, ..call(commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 1, key: api::MuxKey::Backends }.encoded()) }),
        Envelope::Call(api::EnvelopeCall { call: 2, ..call(commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 2, key: api::MuxKey::Backends }.encoded()) }),
        Envelope::Call(api::EnvelopeCall { call: 3, ..call(commands::MuxClose::ID, api::MuxCloseParams { object: 2 }.encoded()) }),
    ]);
}

#[test]
fn cleanup_admission_does_not_open_or_close_another_ssh_route() {
    struct Guard(Grants);
    impl Part for Guard {
        fn id(&self) -> u16 { commands::PermissionSet::PART }
        fn permissions(&self) -> Option<Grants> { Some(self.0.clone()) }
        fn call(&mut self, call: u64, _: u16, _: &[u8], _: u64, out: &mut Out) { out.result(0, call, Outcome::Unsupported); }
    }
    let empty = std::rc::Rc::new(std::cell::RefCell::new(Some(BTreeSet::new())));
    let ssh = super::super::ssh::Ssh::new(crate::ssh::Provider::default(), Default::default()).unwrap();
    let mut reactor = crate::surface::Reactor::new(vec![Box::new(Guard(empty)), Box::new(ssh)], crate::surface::Peer::Ssh);
    let calls = vec![
        Envelope::Call(api::EnvelopeCall { route: 0, call: 1, part: commands::SshClose::PART, command: commands::SshClose::ID, params: api::SshRoute { route: 55, ..Default::default() }.encoded() }),
        Envelope::Call(api::EnvelopeCall { route: 0, call: 2, part: commands::SshOpen::PART, command: commands::SshOpen::ID, params: api::SshOpenParams::default().encoded() }),
    ];
    let ready = vec![(false, false); reactor.descriptors().len()];
    assert_eq!(reactor.step(0, calls, &ready, |_| usize::MAX).unwrap(), vec![
        Envelope::Result(EnvelopeResult { route: 0, call: 1, outcome: Outcome::Error("permission_denied: this connection does not own that object".into()) }),
        Envelope::Result(EnvelopeResult { route: 0, call: 2, outcome: Outcome::Error("permission_denied: This SSH feature is disabled".into()) }),
    ]);
    reactor.end(0);
}

#[test]
fn swift_scope_binds_the_transport_and_real_executable_before_consent() {
    use std::io;
    let stop = crate::ssh::Stop(Vec::new());
    let mut params = api::SshOpenParams { destination: "fixture".into(), transport: api::SshTransport::Swift(Default::default()), ..Default::default() };
    if let api::SshTransport::Swift(transport) = &mut params.transport { transport.user = "user".into(); }
    let mut bytes=Vec::new();messages::wire::Put::put(&params.transport,&mut bytes);
    let expected=api::SshDestination { executable: std::env::current_exe().unwrap().to_string_lossy().into_owned(), destination:"fixture".into(),account:Some("user".into()),options:Vec::new(),configuration_fingerprint:Some(messages::sha256::hash(&bytes).iter().map(|b|format!("{b:02x}")).collect()) };
    assert_eq!(ssh::scope(&params,&stop,&crate::ssh::Provider::default()).unwrap(),expected);
    let root=std::env::temp_dir().join(format!("consent-scope-{}",std::process::id()));std::fs::create_dir(&root).unwrap();
    let alias=root.join("executable");std::os::unix::fs::symlink(&expected.executable,&alias).unwrap();
    let scope=api::SshDestination {executable:alias.to_string_lossy().into_owned(),..expected};
    params.scope=Some(scope.clone());assert_eq!(ssh::scope(&params,&stop,&crate::ssh::Provider::default()).unwrap(),scope);assert_eq!(ssh::recheck(&params,&stop,&crate::ssh::Provider::default()).map_err(|e|e.kind()),Ok(()));
    let cases=[api::SshDestination{destination:"other".into(),..scope.clone()},api::SshDestination{account:Some("other".into()),..scope.clone()},api::SshDestination{configuration_fingerprint:None,..scope.clone()},api::SshDestination{options:vec!["-v".into()],..scope.clone()},api::SshDestination{executable:"/bin/sh".into(),..scope.clone()}];
    for changed in cases {
        params.scope=Some(changed);params.permission=Some(Default::default());params.permission.as_mut().unwrap().capabilities=Some(Vec::new());
        assert_eq!((ssh::scope(&params,&stop,&crate::ssh::Provider::default()).map_err(|e|e.kind()),ssh::choose(&mut params,&crate::ssh::Ask::default(),&stop,&crate::ssh::Provider::default()).map_err(|e|e.kind())),(Err(io::ErrorKind::PermissionDenied),Err(io::ErrorKind::PermissionDenied)));
    }
    params.scope=Some(scope);std::fs::remove_file(&alias).unwrap();std::os::unix::fs::symlink("/bin/sh",&alias).unwrap();
    assert_eq!(ssh::recheck(&params,&stop,&crate::ssh::Provider::default()).map_err(|e|e.kind()),Err(io::ErrorKind::PermissionDenied));
    params.transport=api::SshTransport::Openssh(Default::default());assert_eq!(ssh::scope(&params,&stop,&crate::ssh::Provider::default()).unwrap(),params.scope.clone().unwrap());
    std::fs::remove_file(alias).unwrap();std::fs::remove_dir(root).unwrap();
}

/// 019 core/helper/login.rs:53-55: limits read the agent, never submit a prompt.
#[test]
fn limits_reads_need_agent_inspect_not_submission() {
    use messages::api::{Call,commands};
    let grants=std::rc::Rc::new(std::cell::RefCell::new(Some(BTreeSet::from(["agent.inspect".into()]))));
    for method in ["chat.limits","chat.limits.rows"]{assert_eq!(required(method),"agent.inspect");}
    assert!(allowed(&grants,commands::ChatLimits::PART,commands::ChatLimits::ID,&messages::api::ChatLimitsParams{chat:1}.encoded()));
    assert!(allowed(&grants,commands::ChatLimitsRows::PART,commands::ChatLimitsRows::ID,&messages::api::ChatLimitRowsParams{chat:1,read:None}.encoded()));
}

#[test]
fn udp_unauthorized_epoch_cannot_reset_ceiling_and_restarted_clears_grants() {
    use crate::udp::{conn::{self, Candidate}, frame::{self, Frame}, key::Key, way::Way};
    use ssp::transport::Role;
    let key = Key::random().unwrap();
    let mut server = Way::udp(key.clone(), Role::Server, conn::CONFIG, None).unwrap();
    server.authorize(0);
    let mut client0 = Way::udp(key.clone(), Role::Client, conn::CONFIG, Some(0)).unwrap();
    let (d0, _) = client0.send(1, &[Candidate::new(Frame::Ping(frame::Ping {}), None, 0)]).unwrap();
    assert!(server.open(1, &d0).is_ok());

    // An unauthorized epoch 1 datagram must be dropped before key derivation or restart.
    let mut client1 = Way::udp(key, Role::Client, conn::CONFIG, Some(1)).unwrap();
    let (d1, _) = client1.send(2, &[Candidate::new(Frame::Ping(frame::Ping {}), None, 0)]).unwrap();
    assert!(server.open(2, &d1).is_err());

    // After discovery authorizes epoch 1, epoch 1 is accepted with authorized_restart = true.
    server.authorize(1);
    let arrived = server.open(3, &d1).expect("authorized epoch 1 accepted");
    assert!(arrived.restart && arrived.authorized_restart);

    // Permission::restarted clears both ceiling and active grants.
    let helper = crate::parts::helper::Helper::fixture(false);
    let grants = helper.policy();
    let mut part = Permission::new(helper, crate::surface::Peer::Udp).unwrap();
    let mut out = crate::surface::Out::default();
    part.call(1, commands::PermissionSet::ID, &PermissionGrant { capabilities: vec!["shell.lifecycle".into()] }.encoded(), 0, &mut out);
    assert_eq!(part.reduction(), Some((1, Vec::new())));
    part.reduced(1, Ok(()), 0, &mut out);
    assert!(grants.borrow().as_ref().unwrap().contains("shell.lifecycle"));
    part.restarted(None);
    assert!(grants.borrow().as_ref().unwrap().is_empty());
    assert!(part.ceiling.is_none());
}

#[test]
fn ssh_route_notifications_require_shell_lifecycle() {
    let empty = std::rc::Rc::new(std::cell::RefCell::new(Some(BTreeSet::new())));
    let owners = std::collections::BTreeMap::new();
    let notify = Envelope::Notify(api::EnvelopeNotify { route: 1, part: commands::PtyOpen::PART, notify: 1, data: Vec::new() });
    assert!(!notified(&empty, &owners, &notify));
    let ssh_notify = Envelope::Notify(api::EnvelopeNotify { route: 0, part: commands::SshOpen::PART, notify: 1, data: Vec::new() });
    assert!(!notified(&empty, &owners, &ssh_notify));
    let granted = std::rc::Rc::new(std::cell::RefCell::new(Some(BTreeSet::from(["shell.lifecycle".into()]))));
    assert!(notified(&granted, &owners, &notify));
    assert!(notified(&granted, &owners, &ssh_notify));
}

/// A takeover onto an epoch this connection's own udp.open was issued (a local taking a login's UDP route over through it)
/// keeps the connection's grant, narrowed to what the call was admitted under: no pass runs with an empty one, so a call
/// admitted before it still answers, and a wider grant after it is clamped to the kept one; one narrowed between the
/// udp.open and the takeover stays narrowed. Any other authorized restart (another login's discovery) starts from nothing:
/// the call in flight is refused, and the next grant sets a new ceiling.
#[test]
fn a_takeover_onto_its_own_udp_open_epoch_keeps_the_grant_and_another_starts_from_nothing() {
    use crate::parts::Part;
    use std::{cell::Cell, rc::Rc};
    const AT: (u16, u64) = (60001, 2);
    /// The UDP part's stand-in: the epoch its udp.open was issued, with the grant that call was admitted under.
    struct Issuer(Option<BTreeSet<String>>);
    impl Part for Issuer {
        fn id(&self) -> u16 { commands::UdpOpen::PART }
        fn call(&mut self, call: u64, _: u16, _: &[u8], _: u64, out: &mut crate::surface::Out) { out.result(0, call, Outcome::Unsupported) }
        fn issued(&mut self, at: (u16, u64)) -> Option<BTreeSet<String>> { if at == AT { self.0.take() } else { None } }
    }
    /// A stats.sample call answered only once released: in flight across the takeover.
    struct Held { call: Option<u64>, release: Rc<Cell<bool>> }
    impl Part for Held {
        fn id(&self) -> u16 { commands::StatsGet::PART }
        fn call(&mut self, call: u64, _: u16, _: &[u8], _: u64, _: &mut crate::surface::Out) { self.call = Some(call) }
        fn deadline(&self, now: u64) -> Option<u64> { (self.call.is_some() && self.release.get()).then_some(now) }
        fn step(&mut self, _: u64, _: &[(bool, bool)], out: &mut crate::surface::Out) -> std::io::Result<()> {
            if self.release.get() && let Some(call) = self.call.take() { out.result(0, call, Outcome::Ok(Vec::new())) }
            Ok(())
        }
    }
    let names = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect::<BTreeSet<_>>();
    let call = |call, part, command, params| Envelope::Call(api::EnvelopeCall { route: 0, call, part, command, params });
    let run = |reactor: &mut crate::surface::Reactor, mut calls: Vec<Envelope>, want: u64| {
        let mut got = Vec::new();
        for _ in 0..1000 {
            let ready = vec![(false, false); reactor.descriptors().len()];
            got.extend(reactor.step(0, std::mem::take(&mut calls), &ready, |_| usize::MAX).unwrap());
            if got.iter().any(|e| matches!(e, Envelope::Result(r) if r.call == want)) { break }
        }
        got.into_iter().find_map(|e| match e { Envelope::Result(r) if r.call == want => Some(r.outcome), _ => None }).unwrap()
    };
    let set = |n, granted: &[&str]| call(n, commands::PermissionSet::PART, commands::PermissionSet::ID, PermissionGrant { capabilities: names(granted).into_iter().collect() }.encoded());
    let grant = |outcome: Outcome| match outcome { Outcome::Ok(bytes) => names(&commands::PermissionSet::read_result(&bytes).unwrap().capabilities.iter().map(String::as_str).collect::<Vec<_>>()), other => panic!("{other:?}") };
    // `admitted`: the grant the udp.open was admitted under; `before`: the grant at the takeover; `at`: the epoch it took.
    let takeover = |admitted: &[&str], before: &[&str], at: (u16, u64)| {
        let helper = crate::parts::helper::Helper::fixture(false);
        let grants = helper.policy();
        let release = Rc::new(Cell::new(false));
        let parts: Vec<Box<dyn Part>> = vec![Box::new(Permission::new(helper, crate::surface::Peer::Udp).unwrap()), Box::new(Held { call: None, release: release.clone() }), Box::new(Issuer(Some(names(admitted))))];
        let mut reactor = crate::surface::Reactor::new(parts, crate::surface::Peer::Udp);
        run(&mut reactor, vec![set(1, admitted)], 1);
        if before != admitted { run(&mut reactor, vec![set(2, before)], 2); }
        let ready = vec![(false, false); reactor.descriptors().len()];
        assert!(reactor.step(0, vec![call(3, commands::StatsGet::PART, commands::StatsGet::ID, StatsGetParams {}.encoded())], &ready, |_| usize::MAX).unwrap().is_empty());
        reactor.restarted(Some(at));
        let during = grants.borrow().clone().unwrap();
        release.set(true);
        let answered = run(&mut reactor, Vec::new(), 3);
        let after = grant(run(&mut reactor, vec![set(4, &["stats.sample", "shell.lifecycle", "file.text", "file.write"])], 4));
        (during, answered, after)
    };
    let denied = Outcome::Error("permission_denied: This SSH feature is disabled".into());
    let kept = names(&["stats.sample", "shell.lifecycle"]);
    assert_eq!(takeover(&["stats.sample", "shell.lifecycle"], &["stats.sample", "shell.lifecycle"], AT), (kept.clone(), Outcome::Ok(Vec::new()), kept.clone()));
    assert_eq!(takeover(&["stats.sample", "shell.lifecycle", "file.text"], &["stats.sample", "shell.lifecycle"], AT), (kept.clone(), Outcome::Ok(Vec::new()), kept.clone()));
    let every = names(&["stats.sample", "shell.lifecycle", "file.text", "file.write"]);
    assert_eq!(takeover(&["stats.sample", "shell.lifecycle"], &["stats.sample", "shell.lifecycle"], (60001, 3)), (BTreeSet::new(), denied.clone(), every.clone()));
    assert_eq!(takeover(&["stats.sample", "shell.lifecycle"], &["stats.sample", "shell.lifecycle"], (60002, 2)), (BTreeSet::new(), denied, every));
}

/// Saving an edited file takes the grant that writes files, never the one that reads them.
#[test]
fn saving_a_file_needs_the_write_grant() {
    let params = api::FilesSaveParams { path: b"/a".to_vec(), bytes: Vec::new(), expected: None }.encoded();
    for (granted, allowed) in [("file.write", true), ("file.text", false), ("file.read", false)] {
        let grants: Grants = std::rc::Rc::new(std::cell::RefCell::new(Some(BTreeSet::from([granted.to_owned()]))));
        assert_eq!(super::allowed(&grants, commands::FilesSave::PART, commands::FilesSave::ID, &params), allowed, "{granted}");
    }
}

#[test]
fn remote_copy_in_never_grants_local_staging_operations() {
    struct Files(Grants);
    impl Part for Files {
        fn id(&self) -> u16 { commands::FilesWrite::PART }
        fn permissions(&self) -> Option<Grants> { Some(self.0.clone()) }
        fn call(&mut self, call: u64, _: u16, _: &[u8], _: u64, out: &mut Out) {
            out.result(0, call, Outcome::Ok(Vec::new()));
        }
    }
    let grants = std::rc::Rc::new(std::cell::RefCell::new(Some(BTreeSet::from(["file.write".to_owned()]))));
    let mut reactor = crate::surface::Reactor::new(vec![Box::new(Files(grants))], crate::surface::Peer::Ssh);
    let calls = [commands::FilesWrite::ID, commands::FilesMkdir::ID, commands::FilesMove::ID, commands::FilesRemove::ID]
        .into_iter().enumerate().map(|(i, command)| Envelope::Call(api::EnvelopeCall {
            route: 0, call: i as u64 + 1, part: commands::FilesWrite::PART, command, params: Vec::new(),
        })).collect();
    let ready = vec![(false, false); reactor.descriptors().len()];
    let results = reactor.step(0, calls, &ready, |_| usize::MAX).unwrap();
    reactor.end(0);
    assert_eq!(results.len(), 4);
    for result in results {
        let Envelope::Result(r) = result else { panic!("expected response") };
        if r.call == 1 { assert_eq!(r.outcome, Outcome::Ok(Vec::new())); }
        else { assert!(matches!(r.outcome, Outcome::Error(e) if e.starts_with("permission_denied"))); }
    }
}
