use super::*;

const ID:&str="019a0000-0000-7000-8000-000000000001";

/// NativeChatCommand's double Ctrl+D waits for the helper's supported /quit before sending any key.
#[test]
fn native_commands_stay_available_when_the_thread_becomes_known() {
    let binding=Binding{chat:1,terminal:2,process:Default::default(),session:None,transcript:None,directory:PathBuf::from("/")};
    let value=ChatValue{harness:"Codex".into(),key:"codex".into(),..Default::default()};
    let mut connection=Connection::with(binding,value,Role::Borrowed,Tape::default(),"chat/codex/1".into(),8_000);
    let commands=connection.value.commands.clone();
    assert_eq!(commands.len(),21);
    assert!(commands.iter().any(|command|command=="/quit"));
    connection.state(&Json::parse(&format!(r#"{{"id":"{ID}","status":{{"type":"idle"}},"turns":[]}}"#)).unwrap(),0).unwrap();
    assert_eq!(connection.value.commands,commands);
}

/// A main connection that identified its TUI's new thread (read, not yet persisted) and asked to resume it, answered as
/// Codex answers a thread with no rollout yet: whether it is ready, and the values it published.
fn resume(private:bool)->(bool,Vec<ChatValue>){resumed(private,&format!("no rollout found for thread id {ID}"))}

fn resumed(private:bool,message:&str)->(bool,Vec<ChatValue>){
    let binding=Binding{chat:1,terminal:2,process:Default::default(),session:Some(ID.into()),transcript:None,directory:PathBuf::from("/")};
    let mut connection=Connection::with(binding,ChatValue::default(),Role::Borrowed,Tape::default(),"chat/codex/1".into(),8_000);
    (connection.main,connection.private,connection.initialized)=(true,private,true);
    connection.snapshot=Some(Json::parse(&format!(r#"{{"id":"{ID}","status":{{"type":"idle"}},"turns":[]}}"#)).unwrap());
    let (id,_)=connection.rpc.request(1,"thread/resume",Json::Null,0,8_000).unwrap();
    connection.effects.insert(1,(Some(ID.into()),Effect::Resume));
    let reply=Json::parse(&format!(r#"{{"id":{id},"error":{{"code":-32600,"message":{}}}}}"#,Json::Text(message.into()).write())).unwrap();
    let mut events=Vec::new();connection.incoming(reply,0,&mut events).unwrap();
    (connection.ready,events.into_iter().map(|event|match event{Event::Value{chat:1,value}=>value,_=>panic!("only the thread's value")}).collect())
}

#[test]
fn a_launchs_private_server_publishes_its_new_thread() {
    assert_eq!(resume(true),(true,vec![ChatValue{conversation:Some(ID.into()),..Default::default()}]));
}

/// Codex 0.164.0 answers so while the rollout it created for the thread is still empty (SSHChatIntegrationTests
/// testRemoteTmuxControlModeInSSHCommand: the chat's status, the second message never sent).
#[test]
fn a_new_threads_empty_rollout_is_not_yet_persisted_too() {
    let path=format!("/home/user/.codex/sessions/2026/11/05/rollout-2026-11-05T00-13-01-{ID}.jsonl");
    let message=format!("failed to read thread: thread-store internal error: failed to read session metadata {path}: rollout at {path} is empty");
    assert_eq!(resumed(true,&message),(true,vec![ChatValue{conversation:Some(ID.into()),..Default::default()}]));
    assert!(!unpersisted(&message.replace(ID,"019a0000-0000-7000-8000-000000000002"),ID),"another thread's rollout is not this one's");
}

#[test]
fn any_other_new_thread_stays_provisional() {
    assert_eq!(resume(false),(true,vec![ChatValue::default()]));
}

/// The main TUI's own approval (its PermissionRequest hook off): the thread's status says it waits on it, so Chat points
/// to Terminal until the thread moves on. Notices as a fixture Codex 0.164.0 app-server sent them (ChatEndToEndTests
/// testCodexApprovalWithoutHooksPointsToTerminal: chat/codex/1/channel).
#[test]
fn a_thread_waiting_on_its_tuis_approval_points_to_terminal() {
    const THREAD:&str="01a18ec2-699f-73a1-9422-2b62b3920bae";
    let binding=Binding{chat:1,terminal:2,process:Default::default(),session:Some(THREAD.into()),transcript:None,directory:PathBuf::from("/")};
    let mut connection=Connection::with(binding,ChatValue::default(),Role::Borrowed,Tape::default(),"chat/codex/1".into(),8_000);
    (connection.main,connection.initialized)=(true,true);
    let shown=[r#"{"type":"active","activeFlags":[]}"#,r#"{"type":"active","activeFlags":["waitingOnApproval"]}"#,r#"{"type":"idle"}"#].map(|status|{
        let notice=Json::parse(&format!(r#"{{"method":"thread/status/changed","params":{{"threadId":"{THREAD}","status":{status}}}}}"#)).unwrap();
        let mut events=Vec::new();connection.incoming(notice,0,&mut events).unwrap();
        events.into_iter().map(|event|match event{Event::Value{chat:1,value}=>(value.busy,value.dialog,value.attention),_=>panic!("only the thread's value")}).collect::<Vec<_>>()
    });
    let approval=(true,Some("approval".to_owned()),Some("Codex needs approval in Terminal.".to_owned()));
    assert_eq!(shown,[vec![(true,None,None)],vec![approval],vec![(false,None,None)]]);
}


/// A connection rebound after its predecessor failed carries that failure as attention (Codex 0.166.0 refused a resume
/// of a new thread with "list_turns is not supported yet": SSHLinuxIntegrationTests testLinuxTmuxChatCompatibilityAndRemoteFiles,
/// the second queued message never sent). The next completed turn clears it, and a failed one raises none: its error is
/// the transcript's notice (records.rs), as upstream 0.1.10 (harnesses/codex/src/events.rs).
#[test]
fn a_completed_turn_clears_an_earlier_attention_and_its_own_error_raises_none() {
    let binding=Binding{chat:1,terminal:2,process:Default::default(),session:Some(ID.into()),transcript:None,directory:PathBuf::from("/")};
    let value=ChatValue{attention:Some("list_turns is not supported yet".into()),..Default::default()};
    let mut connection=Connection::with(binding,value,Role::Borrowed,Tape::default(),"chat/codex/1".into(),8_000);
    (connection.main,connection.initialized)=(true,true);
    let shown=[r#"{"id":"t1","status":"completed","error":null}"#,r#"{"id":"t2","status":"failed","error":{"message":"The model failed."}}"#].map(|turn|{
        let notice=Json::parse(&format!(r#"{{"method":"turn/completed","params":{{"threadId":"{ID}","turn":{turn}}}}}"#)).unwrap();
        let mut events=Vec::new();connection.incoming(notice,0,&mut events).unwrap();
        events.into_iter().filter_map(|event|match event{Event::Value{chat:1,value}=>Some((value.busy,value.attention)),_=>None}).collect::<Vec<_>>()
    });
    assert_eq!(shown,[vec![(false,None)],vec![(false,None)]]);
}

#[test]
fn native_compaction_and_thread_closure_need_no_lifecycle_hooks() {
    let binding = Binding { chat: 1, terminal: 2, process: Default::default(), session: Some(ID.into()), transcript: None, directory: PathBuf::from("/") };
    let mut connection = Connection::with(binding, ChatValue { key: "codex".into(), ..Default::default() }, Role::Borrowed, Tape::default(), "chat/codex/1".into(), 8_000);
    (connection.main, connection.initialized) = (true, true);
    for (method, compacting) in [("item/started", true), ("item/completed", false), ("item/started", true)] {
        let notice = Json::parse(&format!(r#"{{"method":"{method}","params":{{"threadId":"{ID}","item":{{"id":"compact-a","type":"contextCompaction"}}}}}}"#)).unwrap();
        let mut events = Vec::new(); connection.incoming(notice, 0, &mut events).unwrap();
        assert_eq!(connection.value.compacting, compacting);
    }
    let notice = Json::parse(&format!(r#"{{"method":"thread/closed","params":{{"threadId":"{ID}"}}}}"#)).unwrap();
    let mut events = Vec::new(); connection.incoming(notice, 0, &mut events).unwrap();
    assert!(!connection.value.compacting);
    assert!(events.iter().any(|event| matches!(event, Event::ActivityEnded { chat: 1 })));
}

/// A connection that takes a chat over (its predecessor's connection dropped mid-turn) carries the chat's value, busy
/// with that turn. The resume's snapshot says the turn completed meanwhile: the chat is no longer busy (it showed
/// "thinking" while the terminal had the answer); a turn still running stays busy.
#[test]
fn a_resumed_thread_is_busy_only_while_its_snapshot_has_a_running_turn() {
    let shown=|status:&str|{
        let binding=Binding{chat:1,terminal:2,process:Default::default(),session:Some(ID.into()),transcript:None,directory:PathBuf::from("/")};
        let value=ChatValue{busy:true,activity:Some("t1".into()),..Default::default()};
        let mut connection=Connection::with(binding,value,Role::Borrowed,Tape::default(),"chat/codex/1".into(),8_000);
        (connection.main,connection.initialized)=(true,true);
        let (id,_)=connection.rpc.request(1,"thread/resume",Json::Null,0,8_000).unwrap();
        connection.effects.insert(1,(Some(ID.into()),Effect::Resume));
        let reply=Json::parse(&format!(r#"{{"id":{id},"result":{{"thread":{{"id":"{ID}","status":{{"type":"idle"}}}},"initialTurnsPage":{{"data":[{{"id":"t1","status":"{status}","items":[]}}]}}}}}}"#)).unwrap();
        // No channel here: the read that follows the resume cannot go out; what the resume published came first.
        let mut events=Vec::new();let _=connection.incoming(reply,0,&mut events);
        events.into_iter().filter_map(|event|match event{Event::Value{chat:1,value}=>Some((value.busy,value.activity)),_=>None}).collect::<Vec<_>>()
    };
    assert_eq!(shown("completed"),vec![(false,None)]);
    assert_eq!(shown("inProgress"),vec![(true,Some("t1".into()))]);
}

#[test]
fn a_confirmed_switch_outranks_the_stored_thread_until_it_catches_up() {
    let binding=Binding{chat:1,terminal:2,process:Default::default(),session:Some(ID.into()),transcript:None,directory:PathBuf::from("/")};
    let mut connection=Connection::with(binding,ChatValue::default(),Role::Borrowed,Tape::default(),"chat/codex/1".into(),8_000);
    connection.value.model=Some("model-a".into());
    // The /model walk read Codex's "Model changed to model-b low".
    connection.selected("model-b",Some("low"),1_000);
    let thread=|name:&str|Json::parse(&format!(r#"{{"thread":{{"id":"{ID}","model":"{name}","reasoningEffort":"low"}}}}"#)).unwrap();
    connection.state(&thread("model-a"),2_000).unwrap();
    assert_eq!(connection.value.model.as_deref(),Some("model-b"),"a read from before the switch");
    connection.state(&thread("model-b"),3_000).unwrap();
    assert_eq!(connection.value.model.as_deref(),Some("model-b"));
    // Caught up, the thread speaks for itself again: a later change made in the terminal.
    connection.state(&thread("model-a"),4_000).unwrap();
    assert_eq!(connection.value.model.as_deref(),Some("model-a"));
    // A switch the thread never shows holds 30 s, not longer.
    connection.selected("model-c",None,10_000);
    connection.state(&thread("model-a"),39_000).unwrap();
    assert_eq!(connection.value.model.as_deref(),Some("model-c"));
    connection.state(&thread("model-a"),40_001).unwrap();
    assert_eq!(connection.value.model.as_deref(),Some("model-a"));
}

#[test]
fn a_successful_resume_retires_the_previous_connections_error() {
    // Mini3's held Codex turn: the previous connection was refused, then the new one resumed
    // the same thread with an in-progress turn. Its first published busy state must not mask work.
    let binding=Binding{chat:1,terminal:2,process:Default::default(),session:Some(ID.into()),transcript:None,directory:PathBuf::from("/")};
    let value=ChatValue{attention:Some("list_turns is not supported yet".into()),..Default::default()};
    let mut connection=Connection::with(binding,value,Role::Borrowed,Tape::default(),"chat/codex/1".into(),8_000);
    (connection.main,connection.initialized)=(true,true);
    let (id,_)=connection.rpc.request(1,"thread/resume",Json::Null,0,8_000).unwrap();
    connection.effects.insert(1,(Some(ID.into()),Effect::Resume));
    let reply=Json::parse(&format!(r#"{{"id":{id},"result":{{"thread":{{"id":"{ID}","status":{{"type":"active","activeFlags":[]}}}},"initialTurnsPage":{{"data":[{{"id":"t1","status":"inProgress","items":[]}}]}}}}}}"#)).unwrap();
    let mut events=Vec::new();let _=connection.incoming(reply,0,&mut events);
    let shown=events.into_iter().find_map(|event|match event{Event::Value{chat:1,value}=>Some(value),_=>None}).unwrap();
    assert!(shown.busy);
    assert_eq!(shown.activity.as_deref(),Some("t1"));
    assert_eq!(shown.attention,None);
}

#[test]
fn a_shared_servers_loaded_thread_does_not_bind_a_fresh_tui() {
    let binding=Binding{chat:1,terminal:2,process:Default::default(),session:None,transcript:None,directory:PathBuf::from("/")};
    let mut connection=Connection::with(binding,ChatValue::default(),Role::Borrowed,Tape::default(),Default::default(),8_000);
    (connection.main,connection.initialized)=(true,true);
    // The managed App Server still has the preceding TUI's user thread loaded; the new TUI has
    // supplied neither a rollout it holds nor a session from its own /status screen.
    let (id,_)=connection.rpc.request(1,"thread/read",Json::Null,0,8_000).unwrap();
    connection.effects.insert(1,(None,Effect::Candidate(VecDeque::new(),Vec::new(),None)));
    let reply=Json::parse(&format!(r#"{{"id":{id},"result":{{"thread":{{"id":"{ID}","source":"cli","ephemeral":false,"path":"/rollout.jsonl"}}}}}}"#)).unwrap();
    let mut events=Vec::new();
    let result=connection.incoming(reply,0,&mut events);
    assert_eq!(connection.binding.session,None,"a loaded thread does not establish this TUI's destination");
    assert!(!events.iter().any(|event| matches!(event,Event::Bound{..}|Event::Records{..})));
    result.unwrap();
}

/// A resume snapshot taken mid-reply: Codex 0.178's messages carry no `status`, a null `completedAtMs` while they
/// stream (its later deltas must extend the item), older versions' `status`.
#[test]
fn a_snapshot_message_still_streaming_takes_its_later_deltas() {
    let parse = |text: &str| Json::parse(text).unwrap();
    assert!(running(&parse(r#"{"type":"agentMessage","text":"Local","startedAtMs":1,"completedAtMs":null}"#)));
    assert!(!running(&parse(r#"{"type":"agentMessage","text":"Local","startedAtMs":1,"completedAtMs":2}"#)));
    assert!(running(&parse(r#"{"type":"commandExecution","status":"inProgress"}"#)));
    assert!(!running(&parse(r#"{"type":"agentMessage","status":"completed","completedAtMs":null}"#)));
    let mut live = super::super::records::Live::default();
    let item = parse(r#"{"type":"agentMessage","id":"msg","text":"Local fix","startedAtMs":1,"completedAtMs":null}"#);
    let open = |item: &Json| object(vec![("turnId", Json::Text("turn".into())), ("item", item.clone())]);
    live.read(if running(&item) { "item/started" } else { "item/completed" }, &open(&item)).unwrap();
    let grown = live.read("item/agentMessage/delta", &parse(r#"{"turnId":"turn","itemId":"msg","delta":"ture reply"}"#)).unwrap();
    assert_eq!(grown.first().map(|item| item.record.text.as_str()), Some("Local fixture reply"));
}

/// A message on its way into Codex's own queue as the connection ends may be there: said so, or the user sends it twice.
#[test]
fn a_queue_change_cut_off_by_the_connections_end_is_uncertain() {
    let binding=Binding{chat:1,terminal:2,process:Default::default(),session:Some(ID.into()),transcript:None,directory:PathBuf::from("/")};
    let mut connection=Connection::with(binding,ChatValue::default(),Role::Borrowed,Tape::default(),"chat/codex/1".into(),8_000);
    connection.rpc.request(1,"thread/queue/add",Json::Null,0,20_000).unwrap();
    connection.effects.insert(1,(None,Effect::QueueChange(9,QueueAction::Add(messages::api::ChatMode::PROMPT))));
    let answers=connection.abandon();
    assert!(answers.iter().any(|event|matches!(event,Event::Reply{call:9,outcome:Outcome::Error(error)} if error.starts_with("uncertain: "))));
}
