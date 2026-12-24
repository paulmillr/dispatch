//! Which conversation a Codex TUI with no private server is in, when the files it holds do not say (0.1.9
//! helper/harnesses/codex/src/harness.rs identify(): the session /status showed selects the rollout).
use super::*;

const PARENT:&str="01a1e29d-47cd-7511-84fd-5fc03e944dc3";
const FORK:&str="01a1e29e-0000-7000-8000-000000000001";
const NEW:&str="01a1e29f-0000-7000-8000-000000000002";

fn process()->api::SshProcess{api::SshProcess{pid:1328,executable:"/bin/codex".into(),..Default::default()}}

/// What observe() records of a TUI holding these sessions' rollouts open.
fn holding(sessions:&[&str])->Vec<u8> {
    let snapshot=crate::process::encode(&crate::process::Snapshot{process:process(),tty:0,group:0,foreground:0,parent:1,uid:501});
    let files=sessions.iter().enumerate().map(|(index,session)|{
        let inode=index as u64+7;
        let metadata=value::list(vec![value::unsigned(1),value::unsigned(inode),value::unsigned(501),value::unsigned(0),value::unsigned(0o100600),value::signed(0),value::signed(0),value::signed(0),value::signed(0)]).encoded();
        let header=format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{session}\"}}}}\n");
        value::map(vec![("path",value::bytes(path(session).as_os_str().as_encoded_bytes())),("device",value::unsigned(1)),("inode",value::unsigned(inode)),
            ("read",value::map(vec![("before",value::bytes(&metadata)),("after",value::bytes(&metadata)),("bytes",value::bytes(header.as_bytes()))]))])
    }).collect();
    value::map(vec![("before",value::bytes(&snapshot)),("after",value::bytes(&snapshot)),("uid",value::unsigned(501)),("files",value::list(files))]).encoded()
}
fn path(session:&str)->PathBuf{format!("/home/sessions/rollout-{session}.jsonl").into()}
fn selected(session:&str,held:bool)->Selected{Selected{session:session.into(),held}}

#[test]
fn a_fork_is_the_session_its_status_showed_while_the_parents_rollout_stays_open() {
    let held=holding(&[PARENT,FORK]);
    let unknown=identity(&held,&process(),None).unwrap_err().to_string();
    assert!(unknown.contains("Multiple Codex session files are open"),"nothing says which of two sessions it is in: {unknown}");
    let during=identity(&held,&process(),Some(&selected(PARENT,true))).expect("the chat's own /fork is being read");
    assert_eq!((during.0.as_deref(),during.1),(Some(PARENT),Some(path(PARENT))),"until /status shows the fork it stays the parent");
    let after=identity(&held,&process(),Some(&selected(FORK,false))).expect("/status showed the fork");
    assert_eq!((after.0.as_deref(),after.1,after.2),(Some(FORK),Some(path(FORK)),true));
}

#[test]
fn a_new_conversation_is_the_session_its_status_showed_until_its_rollout_opens() {
    let before=identity(&holding(&[]),&process(),Some(&selected(NEW,false))).unwrap();
    assert_eq!((before.0.as_deref(),before.1,before.2),(Some(NEW),None,true),"Codex writes no rollout before the first turn");
    let opened=identity(&holding(&[NEW]),&process(),Some(&selected(NEW,false))).unwrap();
    assert_eq!((opened.0.as_deref(),opened.1,opened.2),(Some(NEW),Some(path(NEW)),true));
}

#[test]
fn a_selected_session_whose_rollout_closed_no_longer_names_the_process() {
    let moved=identity(&holding(&[PARENT]),&process(),Some(&selected(FORK,true))).unwrap();
    assert_eq!((moved.0.as_deref(),moved.1,moved.2),(Some(PARENT),Some(path(PARENT)),false),"the files it holds say where it is");
}

/// One process two panes show (or a tmux session two clients follow) is read once for each: its first row stands for
/// it. A candidate no row read fails alone, and the pass goes on (either used to end the helper's loop).
#[test]
fn a_process_read_twice_or_not_at_all_fails_only_that_candidate() {
    let other=api::SshProcess{pid:1329,executable:"/bin/codex".into(),..Default::default()};
    let candidate=|process:api::SshProcess|Found{pane:1,owner:process.clone(),process,directory:"/home".into(),version:None,session:None,transcript:None,failure:None};
    let mut found=vec![candidate(process()),candidate(other)];
    let row=||value::map(vec![("process",value::bytes(&process().encoded())),("value",value::bytes(&holding(&[PARENT])))]);
    let bytes=value::map(vec![("rollouts",value::list(vec![row(),row()])),("versions",value::list(Vec::new()))]).encoded();
    let bytes=value::read(&bytes).unwrap();
    let mut discovery=Discovery::new(Tape::default());
    discovery.read(&mut found,value::view(&bytes)).expect("a candidate's rows are its own");
    assert_eq!((found[0].session.as_deref(),found[0].transcript.clone(),found[0].failure.is_none()),(Some(PARENT),Some(path(PARENT)),true));
    assert!(found[1].failure.is_some()&&found[1].session.is_none(),"the process no row read fails alone");
}
