//! A terminal's agent inherits its backend's permission (permission.set: the whole grant, last one wins, spec "Small things"). A
//! revoked backend ends that agent's chat, never the helper: SSHClaudeIntegration RevocationRejectsPendingApprovals'
//! remote helper ended at the next Claude discovery after its tmux.pane was revoked, and the app's later calls hung.
use super::Tmux;
use messages::api::{self, Call, commands, permission_capability_names as cap};

/// A Claude in a pane of a typed `tmux -CC attach` on a remote helper, its tmux.pane revoked: its chat leaves the list
/// (0.1.9 core/src/dispatch/list.rs lists node.agent bindings) and the helper keeps answering. A second Claude started after the revoke in a native pane is
/// listed only by a discovery after it, which also passes the revoked one. The agent is a shell copied as `claude`
/// that writes its own session registry (~/.claude/sessions/<pid>.json in the test's HOME). Needs tmux.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "its Claude is a copy of /bin/sh writing a Linux session registry (/proc, pid namespace); Darwin kills a copied platform binary")]
fn a_revoked_backend_ends_its_agents_chat_not_the_helper() {
    if isolation::isolated() { return; }
    let granted = [cap::SHELL_LIFECYCLE, cap::TMUX_PANE, cap::AGENT_INSPECT];
    let (mut tmux, pane) = Tmux::shell(1, Some(&granted));
    let home = tmux.child.root.join("h");
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::copy(std::fs::canonicalize("/bin/sh").unwrap(), home.join("bin/claude")).unwrap();
    tmux.attach(8, pane, 5);
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| t.sessions.first().is_some_and(|s| !s.windows.is_empty())));
    let agent = |session: char| format!("{}/bin/claude -c '{}'", home.display(), concat!(
        "d=$HOME/.claude/sessions; mkdir -p $d; s=$(cut -d\" \" -f22 /proc/$$/stat); n=$(readlink /proc/$$/ns/pid); m=$(cat /etc/machine-id 2>/dev/null); ",
        "printf \"{\\\"pid\\\":%s,\\\"kind\\\":\\\"interactive\\\",\\\"pidDomain\\\":\\\"linux:%s:%s\\\",\\\"procStart\\\":\\\"%s\\\",\\\"sessionId\\\":\\\"0b6e2a0c-8f4e-4c5d-9a7b-1c2d3e4f5a6%s\\\",\\\"cwd\\\":\\\"%s\\\",\\\"startedAt\\\":%s,\\\"status\\\":\\\"idle\\\"}\" ",
        "$$ \"$m\" \"$n\" \"$s\" SESSION \"$HOME\" $(date +%s%3N) > $d/$$.json; read x")).replace("SESSION", &session.to_string());
    let sent = Tmux::command(&tmux.child.root, "tmux").args(["send-keys", "-t", "edge", &agent('b'), "Enter"]).output().unwrap();
    assert!(sent.status.success(), "{}", String::from_utf8_lossy(&sent.stderr));
    tmux.call(20, commands::ChatOpen::PART, commands::ChatOpen::ID, api::ChatOpenParams { object: 30, key: api::ChatKey::List }.encoded());
    let rows = |t: &Tmux| t.chats.as_ref().map(|l| l.chats.iter().map(|c| (c.harness.clone(), c.terminal.is_some())).collect::<Vec<_>>());
    tmux.until(&|t| rows(t) == Some(vec![("Claude Code".into(), true)]));
    let before = rows(&tmux);
    tmux.grant(21, &[cap::SHELL_LIFECYCLE, cap::AGENT_INSPECT]);
    tmux.until(&|t| rows(t) == Some(vec![]));
    let revoked = rows(&tmux);
    // A discovery after the revoke: a second Claude typed in a new native pane (object 6) gets listed.
    let session = tmux.trees[&2].sessions[0].id;
    tmux.send(22, commands::MuxCreate::ID, api::MuxCreateParams { parent: session, axis: None, directory: None, command: None, wait: false, login: None, detached: false, environment: None }.encoded());
    tmux.until(&|t| matches!(t.results.get(&22), Some(api::Outcome::Ok(_))));
    let Some(api::Outcome::Ok(bytes)) = tmux.results.get(&22) else { unreachable!() };
    let native = commands::MuxCreate::read_result(bytes).expect("the created pane").pane;
    tmux.pty(23, commands::PtyOpen::ID, api::PtyOpenParams { object: 6, pane: native, grid: None, above: None }.encoded());
    tmux.pty(24, commands::PtySend::ID, api::PtySendParams { object: 6, bytes: format!("{}\n", agent('c')).into_bytes() }.encoded());
    tmux.until(&|t| rows(t) == Some(vec![("Claude Code".into(), true)]));
    // Later calls are still answered after it.
    tmux.send(25, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 40, key: api::MuxKey::Backends }.encoded());
    tmux.until(&|t| t.results.contains_key(&25));
    let claude = |terminal| ("Claude Code".to_string(), terminal);
    assert_eq!((before, revoked, rows(&tmux), tmux.results.get(&21).map(|o| matches!(o, api::Outcome::Ok(_))), tmux.results.get(&25).cloned()),
        (Some(vec![claude(true)]), Some(vec![]), Some(vec![claude(true)]), Some(true), Some(api::Outcome::Ok(Vec::new()))));
}
