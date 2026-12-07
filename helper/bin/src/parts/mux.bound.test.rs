//! Upstream bound_topology.rs's first topology names an already-running Claude. The current typed mux harness,
//! with the same process-owned registry producer as mux.revoke.test.rs, avoids a Claude install for this contract.
use super::*;

#[test]
fn a_topology_bound_client_gets_the_running_agent_in_its_first_topology() {
    if isolation::isolated() { return; }
    let (mut tmux,pane)=Tmux::shell(1,None);
    tmux.send(40,commands::MuxOpen::ID,api::MuxOpenParams{object:40,key:MuxKey::Backends,features:Some(vec!["topology.bound".into()])}.encoded());
    tmux.until(&|t|t.results.contains_key(&40));
    assert_eq!(tmux.results[&40],Outcome::Ok(Vec::new()));
    let home=tmux.child.root.join("h");
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::copy(std::fs::canonicalize("/bin/sh").unwrap(),home.join("bin/claude")).unwrap();
    let agent=format!("{}/bin/claude -c '{}'",home.display(),concat!(
        "d=$HOME/.claude/sessions; mkdir -p $d; s=$(cut -d\" \" -f22 /proc/$$/stat); n=$(readlink /proc/$$/ns/pid); m=$(cat /etc/machine-id 2>/dev/null); ",
        "printf \"{\\\"pid\\\":%s,\\\"kind\\\":\\\"interactive\\\",\\\"pidDomain\\\":\\\"linux:%s:%s\\\",\\\"procStart\\\":\\\"%s\\\",\\\"sessionId\\\":\\\"0b6e2a0c-8f4e-4c5d-9a7b-1c2d3e4f5a6b\\\",\\\"cwd\\\":\\\"%s\\\",\\\"startedAt\\\":%s,\\\"status\\\":\\\"idle\\\"}\" ",
        "$$ \"$m\" \"$n\" \"$s\" \"$HOME\" $(date +%s%3N) > $d/$$.json; read x"));
    assert!(Tmux::command(&tmux.child.root,"tmux").args(["new-window","-d","-t","edge",&agent]).status().unwrap().success());
    let started=Instant::now();
    while !home.join(".claude/sessions").read_dir().is_ok_and(|files|files.flatten().any(|file|std::fs::read_to_string(file.path()).is_ok_and(|text|Json::parse(&text).is_ok_and(|value|value.get("sessionId").and_then(Json::text)==Some("0b6e2a0c-8f4e-4c5d-9a7b-1c2d3e4f5a6b"))))) {
        assert!(started.elapsed()<Duration::from_secs(5),"the existing agent did not publish its registry");
        std::thread::sleep(Duration::from_millis(10));
    }
    let started=Instant::now();
    tmux.attach(8,pane,5);
    tmux.until(&|t|t.trees_seen.get(&5).is_some_and(|trees|trees.iter().any(|tree|!tree.sessions.is_empty())));
    tmux.call(41,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:41,key:api::ChatKey::List}.encoded());
    tmux.until(&|t|t.chats.as_ref().is_some_and(|list|list.chats.iter().any(|chat|chat.terminal.is_some())));
    assert!(tmux.chats.as_ref().is_some_and(|list|list.chats.iter().any(|chat|chat.terminal.is_some())),"the live discovery never bound the existing agent");
    let first=tmux.trees_seen[&5].iter().find(|tree|!tree.sessions.is_empty()).unwrap();
    assert!(first.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).any(|p|p.chat.is_some()),"first topology: {:?}; live discovery: {:?}",tmux.trees_seen[&5],tmux.chats);
    let chat=tmux.chats.as_ref().unwrap().chats.iter().find(|chat|chat.terminal.is_some()).unwrap();
    let bound=first.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).find(|p|Some(p.id)==chat.terminal).unwrap();
    assert_eq!((bound.chat,bound.agent.as_ref().map(|a|a.app.as_str())),(Some(chat.chat),Some("claude")));
    assert!(started.elapsed()<Duration::from_secs(5),"{:?}",started.elapsed());
}
