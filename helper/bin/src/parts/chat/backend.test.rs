use super::*;
use crate::{channel::{Channel,socket::Address},chat::{Binding,Event},tape::Tape};

/// Launches and an unsupported setup answer without waiting for Chat's first step.
#[test]
fn launches_and_setup_answer_before_chats_first_step() {
    use crate::parts::Part;
    use messages::api::{Call,commands};
    let mut part=super::super::Chat::new(crate::parts::helper::Helper::fixture(false));
    let mut out=crate::surface::Out::default();
    part.call(1,commands::ChatLaunches::ID,&api::ChatLaunchesParams::default().encoded(),0,&mut out);
    part.call(2,commands::ChatSetup::ID,&api::ChatSetupParams{harness:"missing".into(),..Default::default()}.encoded(),0,&mut out);
    let launches=api::ChatLaunches{launches:vec![
        api::ChatLaunch{key:"claude".into(),label:"Claude Code".into(),program:Some("claude".into())},
        api::ChatLaunch{key:"pi".into(),label:"Pi".into(),program:Some("pi".into())},
        api::ChatLaunch{key:"codex".into(),label:"Codex".into(),program:Some("codex".into())},
        api::ChatLaunch{key:"agy".into(),label:"Antigravity".into(),program:Some("agy".into())},
        api::ChatLaunch{key:"grok".into(),label:"Grok".into(),program:Some("grok".into())},
    ]};
    let reply=|call,outcome|api::Envelope::Result(api::EnvelopeResult{route:0,call,outcome});
    assert_eq!(out.envelopes,vec![
        reply(1,Outcome::Ok(launches.encoded())),
        reply(2,Outcome::Error(std::io::Error::from(std::io::ErrorKind::InvalidInput).to_string())),
    ]);
}

/// chat.projects answers from its worker at a later step (the agents' folders of this account: whatever they are here,
/// they decode), and a limit past 200 is refused at once.
#[test]
fn projects_answer_from_their_worker_and_refuse_a_limit_past_two_hundred() {
    use crate::parts::Part;
    use messages::api::{Call,commands};
    let mut part=super::super::Chat::new(crate::parts::helper::Helper::fixture(false));
    let mut out=crate::surface::Out::default();
    part.call(1,commands::ChatProjects::ID,&api::ChatProjectsParams{limit:201}.encoded(),0,&mut out);
    assert!(matches!(&out.envelopes[..],[api::Envelope::Result(api::EnvelopeResult{call:1,outcome:Outcome::Error(why),..})] if why.starts_with("invalid_input")));
    out.envelopes.clear();
    part.call(2,commands::ChatProjects::ID,&api::ChatProjectsParams{limit:5}.encoded(),0,&mut out);
    assert!(out.envelopes.is_empty(),"the worker answers, not the call");
    let mut answer=None;
    for _ in 0..500 {
        part.step(0,&[],&mut out).unwrap();
        if let Some(found)=out.envelopes.iter().find_map(|e|match e {api::Envelope::Result(r) if r.call==2=>Some(r.outcome.clone()),_=>None}){answer=Some(found);break}
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let Some(Outcome::Ok(bytes))=answer else{panic!("no chat.projects answer: {answer:?}")};
    assert!(api::ChatProjects::decode(&bytes).is_some_and(|rows|rows.projects.len()<=5));
}

/// A channel captured live against a real socket, whose close completion then fails: the recorded connect, resource
/// and begin-close rows are real; only the `closed` answer is the injected failure.
fn failing(section:&str)->Channel {
    let dir=isolation::sockets().join(format!("dispatch-backend-fail-{}-{}",std::process::id(),section.replace('/',"-")));
    std::fs::create_dir_all(&dir).unwrap();let path=dir.join("socket");let _=std::fs::remove_file(&path);
    let _listener=std::os::unix::net::UnixListener::bind(&path).unwrap();
    let recording=Tape::record();
    let mut live=Channel::connect(Address::Unix(path.clone()),recording.clone(),section.into()).unwrap();live.begin_close().unwrap();
    recording.ready(section,"closed",||Some((Vec::new(),Err(std::io::Error::other("injected close failure"))))).unwrap();
    let replay=Tape::replay(recording.take().into_iter().map(|row|(0,row)).collect());
    drop(live);std::fs::remove_dir_all(&dir).unwrap();
    Channel::connect(Address::Unix(path),replay,section.into()).unwrap()
}

fn binding(chat:u32)->Binding{Binding{chat,terminal:0,process:api::SshProcess{pid:chat,..Default::default()},session:None,transcript:None,directory:"/".into()}}

#[test]
fn a_claude_side_waits_for_its_fresh_parent_observation() {
    for (revision,allowed,now) in [(2,true,1),(1,false,1),(1,true,20_000)] {
        let mut sides=claude::sides::Sides::default();
        let mut parent=binding(1);parent.session=Some("11111111-1111-4111-8111-111111111111".into());
        sides.open(7,parent,2,api::ChatValue{key:"claude".into(),..Default::default()},
            "Which handler runs first?".into(),true,Tape::default(),2,0).unwrap();
        assert!(sides.step(&[],1,true,0).unwrap().is_empty());
        assert_eq!(sides.deadline(),Some(20_000),"an older observation cannot reject the opening");
        sides.step(&[],revision,allowed,now).unwrap();
        assert_eq!(sides.deadline(),None,"a fresh missing parent, withdrawn permission or expiry rejects it");
    }
}

/// A side conversation whose process cannot be closed cleanly ends alone: the step goes on, the side ends, and its
/// opening call is answered with the reason (it was an error that ended the helper).
#[test]
fn a_side_whose_close_fails_ends_alone() {
    let mut sides=claude::sides::Sides::default();
    let mut parent=binding(1);parent.session=Some("11111111-1111-4111-8111-111111111111".into());
    sides.open(7,parent,2,api::ChatValue{key:"claude".into(),..Default::default()},"Which handler runs first?".into(),true,Tape::default(),2,0).unwrap();
    sides.opened(2,failing("chat/claude/2/side/channel"));
    let mut events=Vec::new();
    for _ in 0..500 {
        events.extend(sides.step(&[],2,false,1).expect("a side's failure is its own"));
        if sides.finished(){break}
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(sides.finished(),"the side ended");
    assert!(events.iter().any(|event|matches!(event,Event::Reply{call:7,outcome:Outcome::Error(_)})),"{} events",events.len());
}

#[test]
fn mux_bindings_are_unique_live_and_permitted() {
    let helper=crate::parts::helper::Helper::fixture(false);
    let owner=helper.native();let native=owner.borrow();let mut backend=Backend::new();
    let add=|backend:&mut Backend,chat|{let mut binding=binding(chat);binding.terminal=7;backend.bound(binding,api::ChatValue{key:"claude".into(),..Default::default()});};
    add(&mut backend,1);
    assert_eq!(backend.bindings(&native),BTreeMap::from([(7,(1,"claude".into()))]));
    add(&mut backend,2);
    assert!(backend.bindings(&native).is_empty(),"two owners of one terminal name neither");
    backend.live.get_mut(&2).unwrap().retired=true;
    assert_eq!(backend.bindings(&native),BTreeMap::from([(7,(1,"claude".into()))]));
    backend.live.get_mut(&1).unwrap().failed=true;
    assert!(backend.bindings(&native).is_empty());
    backend.live.get_mut(&1).unwrap().failed=false;
    backend.installs.insert("claude".into(),Installed::Disabled);
    assert!(backend.bindings(&native).is_empty());
    backend.installs.clear();*backend.policy.borrow_mut()=Some(BTreeSet::new());
    assert!(backend.bindings(&native).is_empty(),"a withdrawn inspection grant cannot label a pane");
}

/// One chat's backend connection failing to close ends that chat only: the helper's step goes on, the failed chat's
/// pending call is answered once, the chat is retired and failed with the error as its attention, and its neighbour
/// (same harness, no failure) is untouched. `inject` puts the failing connection under chat 1 with pending call 7.
fn isolated(key:&str,inject:impl FnOnce(&mut Backend,Binding))->(Vec<std::io::Result<()>>,Vec<(u64,Outcome)>,Vec<(bool,bool,Option<String>)>) {
    use std::process::{Child,Command,Stdio};
    struct Owner(Child);
    impl Drop for Owner {
        fn drop(&mut self) {
            // Close the pipe so cat exits, and reap it even if the test panics.
            drop(self.0.stdin.take());
            let _=self.0.wait();
        }
    }
    // Live discovery rechecks the full process identity independently of the close result.
    // Give each chat its own child, kept alive by its pipe, not an arbitrary PID from the host.
    let owners=[1,2].map(|chat|(chat,Owner(Command::new("/bin/cat").stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap())));
    let [failed,neighbour]=owners.each_ref().map(|(chat,owner)|Binding{process:crate::process::spawned(owner.0.id()),..binding(*chat)});
    let helper=crate::parts::helper::Helper::fixture(false);
    let mut backend=Backend::new();backend.attach(helper);
    for binding in [failed.clone(),neighbour]{backend.receive(Event::Bound{binding,value:api::ChatValue{key:key.into(),..Default::default()}});}
    backend.clients.insert(3,Client::default());backend.requests.insert(7,(3,70,"chat.open"));
    inject(&mut backend,failed);
    let steps=(0..2).map(|_|backend.step(0)).collect();
    let replies=backend.clients[&3].replies.iter().cloned().collect();
    let chats=[1,2].iter().map(|chat|{let live=&backend.live[chat];(live.retired,live.failed,live.value.attention.clone())}).collect();
    (steps,replies,chats)
}

#[test]
fn a_failing_codex_channel_ends_only_its_chat() {
    let (steps,replies,chats)=isolated("codex",|backend,binding|backend.codex.as_mut().unwrap().__closing(binding,failing("chat/codex/1"),7));
    assert_eq!(steps.iter().map(|step|step.as_ref().map_err(ToString::to_string).cloned()).collect::<Vec<_>>(),vec![Ok(()),Ok(())]);
    assert_eq!(replies,vec![(70,Outcome::Error("unavailable: No verified harness is bound to this terminal".into()))]);
    assert_eq!(chats,vec![(true,true,Some("injected close failure".into())),(false,false,None)]);
}

#[test]
fn a_failing_pi_connection_ends_only_its_chat() {
    let (steps,replies,chats)=isolated("pi",|backend,binding|backend.pi.as_mut().unwrap().__closing(5,binding.chat,7,failing("chat/pi/5")));
    assert_eq!(steps.iter().map(|step|step.as_ref().map_err(ToString::to_string).cloned()).collect::<Vec<_>>(),vec![Ok(()),Ok(())]);
    assert_eq!(replies,vec![(70,Outcome::Error("The Pi conversation ended before its request completed.".into()))]);
    assert_eq!(chats,vec![(true,true,Some("injected close failure".into())),(false,false,None)]);
}


#[test]
fn codex_rosters_survive_turns_but_end_on_conversation_or_process_change() {
    for replacement in 0..3 {
        let mut backend = Backend::new();
        let mut first = binding(1); first.session = Some("first".into());
        backend.bound(first.clone(), api::ChatValue { key: "codex".into(), ..Default::default() });
        backend.agents.insert(1, vec![("agent-a".into(), "worker".into())]);
        for busy in [true, false, true] {
            backend.receive(Event::Value { chat: 1, value: api::ChatValue { key: "codex".into(), busy, ..Default::default() } });
            assert_eq!(backend.live[&1].value.agents, ["worker"]);
        }
        backend.bound(first.clone(), backend.live[&1].value.clone());
        assert_eq!(backend.live[&1].value.agents, ["worker"], "An ordinary history refresh retains activity");
        let mut next = first.clone();
        match replacement { 0 => next.session = Some("second".into()), 1 => next.process.pid += 1, _ => next.process.seconds += 1 }
        backend.bound(next, api::ChatValue { key: "codex".into(), ..Default::default() });
        assert!(backend.live[&1].value.agents.is_empty());
        assert!(!backend.agents.contains_key(&1));
    }
}

/// Upstream helper/harnesses/codex/src/lifecycle.test.rs:141-158: a resumed conversation in a new process
/// starts its own roster; the old process's exit cannot clear it, the new one's exit forgets it.
#[test]
fn an_old_codex_process_exit_cannot_clear_its_replacements_roster() {
    let mut backend = Backend::new();
    let mut first = binding(1); first.session = Some("first".into());
    backend.bound(first.clone(), api::ChatValue { key: "codex".into(), ..Default::default() });
    backend.agents.insert(1, vec![("agent-a".into(), "worker".into())]);
    let mut resumed = first.clone(); resumed.process.seconds += 1; // the same PID and conversation, another process
    backend.bound(resumed.clone(), api::ChatValue { key: "codex".into(), ..Default::default() });
    assert!(backend.live[&1].value.agents.is_empty());
    backend.agents.insert(1, vec![("agent-b".into(), "explorer".into())]);
    backend.bound(resumed.clone(), backend.live[&1].value.clone());
    assert_eq!(backend.live[&1].value.agents, ["explorer"]);
    backend.forget("codex", std::slice::from_ref(&first.process));
    assert_eq!(backend.live[&1].value.agents, ["explorer"], "An old process's exit cannot clear its replacement");
    assert!(!backend.live[&1].retired);
    backend.forget("codex", std::slice::from_ref(&resumed.process));
    assert!(backend.live[&1].retired);
    assert!(backend.live[&1].value.agents.is_empty());
    assert!(!backend.agents.contains_key(&1), "The ended process's roster is forgotten");
}

#[test]
fn native_thread_closure_ends_hook_activity_without_waiting_for_a_hook() {
    let mut backend = Backend::new();
    let mut first = binding(1); first.session = Some("first".into());
    backend.bound(first, api::ChatValue { key: "codex".into(), compacting: true, ..Default::default() });
    backend.agents.insert(1, vec![("agent-a".into(), "worker".into())]);
    backend.receive(Event::ActivityEnded { chat: 1 });
    assert!(backend.live[&1].value.agents.is_empty());
    assert!(!backend.live[&1].value.compacting);
    assert!(!backend.agents.contains_key(&1));
}

/// A claude chat (chat 1) of a fixture helper's backend, with client 3, and a walk of it in flight: a model selection
/// (call 9, its request from client 3's call 69), `waiting` on an input its terminal has not taken yet.
fn walking(waiting:bool)->Backend {
    let helper=crate::parts::helper::Helper::fixture(false);
    let mut backend=Backend::new();backend.attach(helper);
    backend.receive(Event::Bound{binding:binding(1),value:api::ChatValue{key:"claude".into(),..Default::default()}});
    backend.clients.insert(3,Client::default());backend.requests.insert(9,(3,69,crate::parts::permission::required("chat.send")));
    let mut walk=Control::new(9,binding(1),Navigation{agy:Default::default(),grok:Default::default(),menu:Menu::Select(api::ChatModelParams{chat:1,model:"opus".into(),effort:None}),walk:Default::default(),submitted:false,typed:false,identifying:false},0);
    walk.waiting=waiting;backend.controls.insert(1,walk);backend
}
/// The walk of chat 1 ends with its own result.
fn finish(backend:&mut Backend){let walk=backend.controls.remove(&1).unwrap();backend.model_finished(1,walk,Err(Outcome::Error("the walk's result".into())));}
fn stop(backend:&mut Backend,call:u64)->Result<bool,String>{backend.dispatch(3,call,&api::command::Chat::Stop(api::ChatRef{chat:1}),0).map_err(|e|e.to_string())}
/// The request id the backend gave client 3's `call`.
fn request(backend:&Backend,call:u64)->Option<u64>{backend.requests.iter().find_map(|(&id,(client,asked,_))|(*client==3&&*asked==call).then_some(id))}

/// A Stop that comes while a walk of its chat runs waits for that walk, never refused: once the walk ended (with its own
/// result) the Stop runs, as a walk of its own.
#[test]
fn a_stop_during_a_walk_runs_once_the_walk_ends() {
    let mut backend=walking(false);
    assert_eq!(stop(&mut backend,71),Ok(true));
    let id=request(&backend,71).expect("the Stop is a request of client 3");
    assert_eq!(backend.controls[&1].call,9,"the walk goes on");
    // The walk ends with its own result, then the Stop runs.
    finish(&mut backend);
    backend.step(1).unwrap();
    assert_eq!(backend.clients[&3].replies.iter().cloned().collect::<Vec<_>>(),vec![(69,Outcome::Error("the walk's result".into()))],"the walk answered its own call");
    assert_eq!(backend.controls.get(&1).map(|walk|walk.call),Some(id),"the Stop runs next");
}

/// An answer to a chat's native form that comes while a walk of the chat reads a menu waits for it the same way.
#[test]
fn a_form_answer_during_a_walk_runs_once_the_walk_ends() {
    let mut backend=walking(false);
    let live=backend.live.get_mut(&1).unwrap();live.value.key="codex".into();
    live.prompt=Some(api::ChatInteraction{id:"form".into(),questions:vec![api::ChatQuestion{id:"prompt".into(),options:vec![Default::default(),Default::default()],..Default::default()}],..Default::default()});
    let answer=api::command::Chat::Answer(api::ChatAnswerParams{chat:1,interaction:"form".into(),answers:vec![api::ChatAnswer{question:"prompt".into(),reply:api::ChatReply::Options(api::ChatReplyOptions{indices:vec![1]})}]});
    assert_eq!(backend.dispatch(3,72,&answer,0).map_err(|e|e.to_string()),Ok(true));
    let id=request(&backend,72).expect("the answer is a request of client 3");
    finish(&mut backend);
    backend.step(1).unwrap();
    assert_eq!(backend.controls.get(&1).map(|walk|walk.call),Some(id),"the answer runs next");
}

/// A walk whose key its terminal never takes: the key ends after `STALL` with nothing taken, the walk with it, and the
/// Stop queued behind it then runs.
#[test]
fn a_stop_behind_a_walk_whose_key_is_never_taken_runs_after_the_stall_bound() {
    let mut backend=walking(true);
    typing(&mut backend,9,Some(crate::parts::permission::required("chat.send")));
    assert_eq!(stop(&mut backend,71),Ok(true));
    let id=request(&backend,71).unwrap();
    backend.step(0).unwrap();backend.step(STALL-1).unwrap();
    assert_eq!((backend.controls[&1].call,backend.clients[&3].replies.len()),(9,0),"within the bound the walk waits for its key");
    backend.step(STALL).unwrap();
    assert_eq!(backend.clients[&3].replies.iter().map(|(call,_)|*call).collect::<Vec<_>>(),vec![69],"the walk ended with its key");
    assert_eq!(backend.controls.get(&1).map(|walk|walk.call),Some(id),"the Stop runs");
}

/// Input of `call` (10 bytes, token 1) to chat 1's pane 0, a terminal nothing reads unless the test takes its bytes.
fn typing(backend:&mut Backend,call:u64,control:Option<&'static str>) {
    let owner=backend.native.clone().unwrap();let mut native=owner.borrow_mut();
    let mut pane=crate::native::Pane::external(String::new(),80,24);pane.input(backend.source,1,b"0123456789".to_vec());native.panes.insert(0,pane);
    backend.written.insert(1,Written{call,chat:1,pane:0,token:1,length:10,control,command:false,binding:binding(1),owner:None,input:VecDeque::new(),
        typed:false,settle:0,drain:None,settled:false,rpc:false,result:None,wait:None,moved:0,left:usize::MAX,begun:true});
}
/// A plain send in flight: client 3's call 70, `typing`.
fn sending()->Backend {
    let mut backend=walking(false);backend.controls.clear();backend.requests.insert(7,(3,70,crate::parts::permission::required("chat.send")));
    typing(&mut backend,7,None);backend
}
fn take(backend:&Backend,count:usize){backend.native.as_ref().unwrap().borrow_mut().panes.get_mut(&0).unwrap().consume(count).unwrap();}
fn sent(backend:&Backend)->Vec<(u64,Outcome)>{backend.clients[&3].replies.iter().cloned().collect()}

/// An input its terminal keeps taking, however slowly, never ends by the stall bound: here a byte every `STALL`-1 ms,
/// nearly ten times the bound in all, and it is written.
#[test]
fn a_slow_input_that_keeps_moving_is_written() {
    let mut backend=sending();
    backend.step(0).unwrap();
    for at in 1..10 {take(&backend,1);backend.step(at*(STALL-1)).unwrap();}
    assert_eq!(sent(&backend),vec![],"still moving");
    take(&backend,1);backend.step(10*(STALL-1)).unwrap();
    assert_eq!(sent(&backend),vec![(70,Outcome::Ok(api::ChatSent{written:true,uncertain:false,reason:None}.encoded()))]);
}

/// An input its terminal stops taking ends `STALL` after the last byte it took. None of it taken: it is taken back (it
/// never comes late) and not written. Partly taken: the rest stays queued, the result uncertain.
#[test]
fn a_stalled_input_ends_after_the_stall_bound() {
    for taken in [0,4] {
        let mut backend=sending();
        // Its bound counts from its start, or from the last bytes taken (here at 1000).
        backend.step(0).unwrap();let from=if taken>0{take(&backend,taken);backend.step(1000).unwrap();1000}else{0};
        backend.step(from+STALL-1).unwrap();
        assert_eq!(sent(&backend),vec![],"{taken} taken: within the bound");
        backend.step(from+STALL).unwrap();
        let reason=Some("deadline: The terminal did not take the input.".to_owned());
        assert_eq!(sent(&backend),vec![(70,Outcome::Ok(api::ChatSent{written:false,uncertain:taken>0,reason}.encoded()))],"{taken} taken");
        let left=backend.native.as_ref().unwrap().borrow().panes[&0].remaining(backend.source,1);
        assert_eq!(left,(taken>0).then_some(10-taken),"{taken} taken: what stays queued");
    }
}

/// Queued commands of a chat run in the order they came; one cancelled (call() is cancellable) leaves its queue and
/// never runs.
#[test]
fn queued_commands_keep_their_order_and_a_cancelled_one_never_runs() {
    let mut backend=walking(false);
    for call in [71,72,73]{assert_eq!(stop(&mut backend,call),Ok(true));}
    let ids=[71,72,73].map(|call|request(&backend,call).unwrap());
    assert_eq!(backend.queued[&1].iter().map(|queued|queued.id).collect::<Vec<_>>(),ids.to_vec());
    assert_eq!(backend.cancel(Some(ids[0])).unwrap(),true);
    assert_eq!((backend.queued[&1].iter().map(|queued|queued.id).collect::<Vec<_>>(),request(&backend,71)),(ids[1..].to_vec(),None));
    finish(&mut backend);
    backend.step(1).unwrap();
    assert_eq!(backend.controls.get(&1).map(|walk|walk.call),Some(ids[1]),"the next in order runs, not the cancelled one");
}

/// The host's accepted messages use the same input owner as a walk and its deferred Stop.
#[test]
fn a_host_message_waits_for_a_walk_and_its_queued_stop() {
    let mut backend=walking(false);let binding=backend.live[&1].binding.clone();
    // As in walking(), the harness is bound by the controller fixture; admission's real PTY
    // ownership check is covered by backend.queue.test.rs.
    backend.queues.as_mut().unwrap().command(3,70,&binding,&api::command::Chat::QueueAdd(api::ChatQueueAddParams {
        chat:1,text:"after the current turn".into(),mode:api::ChatMode::PROMPT,..Default::default()
    }),&[]).unwrap();
    assert_eq!(stop(&mut backend,71),Ok(true));let id=request(&backend,71).unwrap();
    backend.step(0).unwrap();
    assert_eq!(backend.controls[&1].call,9);
    assert_eq!(backend.live[&1].value.queue.len(),1);
    assert!(!backend.queues.as_ref().unwrap().automatic(9));
    finish(&mut backend);backend.step(1).unwrap();
    assert_eq!(backend.controls[&1].call,id,"the queued Stop runs before a held message");
    assert_eq!(backend.live[&1].value.queue[0].paused,Some(api::ChatPause::STOPPED));
}

/// A write completion releases its queue mark before the FIFO retries Stop in the same pass.
#[test]
fn a_stop_after_a_host_send_runs_in_the_pass_that_completes_its_input() {
    let mut backend=sending();let binding=backend.live[&1].binding.clone();
    backend.queues.as_mut().unwrap().direct(7,&binding,true).unwrap();
    assert_eq!(stop(&mut backend,71),Ok(true));let id=request(&backend,71).unwrap();
    take(&backend,10);backend.step(0).unwrap();
    assert_eq!(backend.clients[&3].replies.iter().map(|(call,_)|*call).collect::<Vec<_>>(),vec![70]);
    assert_eq!(backend.controls.get(&1).map(|walk|walk.call),Some(id));
}

/// A live Pi's transcript page is shown with the state Pi gives after the write, never beside the state it had before
/// (upstream helper/harnesses/pi/src/transcript.rs:59-121): the new turn's start must not arrive with the
/// old idle value, or the app ends its "starting" hold and sends its next queued message into the busy turn.
#[test]
fn a_held_pi_transcript_page_shows_with_the_state_asked_after_it() {
    let mut backend=Backend::new();
    let mut pi=binding(1);pi.session=Some("session".into());
    backend.bound(pi,api::ChatValue{key:"pi".into(),busy:false,activity:Some("idle".into()),..Default::default()});
    let started=::chat::Item{record:api::ChatRecord{id:"turn:started".into(),turn:Some("turn".into()),kind:api::ChatKind(0),..Default::default()},..Default::default()};
    let parsed=crate::chat::Parsed{items:vec![(0,started)],..Default::default()};
    backend.live.get_mut(&1).unwrap().held.push(("generation".into(),parsed));
    assert!(backend.live[&1].merge.records().is_empty(),"a held page shows nothing yet");
    backend.receive(Event::Value{chat:1,value:api::ChatValue{key:"pi".into(),busy:true,activity:Some("working".into()),..Default::default()}});
    let live=&backend.live[&1];
    assert!(live.held.is_empty());
    assert!(live.value.busy);
    assert_eq!(live.merge.records().iter().map(|item|item.record.id.as_str()).collect::<Vec<_>>(),["turn:started"]);
}

/// A chat list row's preview is the newest agent message with text, cut at 280 characters, and its time the newest
/// record's (upstream helper/core dispatch/list.rs `last`).
#[test]
fn a_list_rows_preview_is_its_newest_agent_message_and_its_time_the_newest_records() {
    let item = |kind: api::ChatKind, text: &str, time: Option<i64>| chat::Item {
        record: api::ChatRecord { kind, text: text.into(), time_ms: time, ..Default::default() }, ..Default::default()
    };
    let items = [item(api::ChatKind::USER, "Fix it", Some(1)), item(api::ChatKind::ASSISTANT, "  Done.  ", Some(2)),
                 item(api::ChatKind::ASSISTANT, " ", Some(3)), item(api::ChatKind::USER, "And the test?", None)];
    assert_eq!(last(&items), (Some("Done.".into()), Some(3)));
    let long = "é".repeat(300);
    assert_eq!(last(&[item(api::ChatKind::ASSISTANT, &long, None)]).0, Some(format!("{}…", "é".repeat(280))));
    assert_eq!(last(&[item(api::ChatKind::USER, "Only a prompt", None)]), (None, None));
}

/// 0.1.9 dispatch/list.test.rs:20: a row's `reply_ms` is the answer's time, or its turn's end when that is later (an
/// interrupt before any answer), never a later record's (a native command's output, a compaction notice).
#[test]
fn the_reply_is_the_answer_or_a_later_turn_end_never_a_later_record() {
    let item = |kind: api::ChatKind, text: &str, time: i64| chat::Item {
        record: api::ChatRecord { kind, text: text.into(), time_ms: Some(time), ..Default::default() }, ..Default::default()
    };
    let records = [item(api::ChatKind::TURN_STARTED, "", 1), item(api::ChatKind::ASSISTANT, "Fixed.", 2), item(api::ChatKind::TURN_ENDED, "", 3),
                   item(api::ChatKind::OUTPUT, "Set model to Sonnet", 4), item(api::ChatKind::NOTICE, "Conversation compacted", 5)];
    assert_eq!((last(&records), reply_ms(&records)), ((Some("Fixed.".into()), Some(5)), Some(3)));
    assert_eq!(reply_ms(&[item(api::ChatKind::TURN_STARTED, "", 1), item(api::ChatKind::TURN_ENDED, "", 2)]), Some(2));
    assert_eq!(reply_ms(&[item(api::ChatKind::USER, "Only a prompt", 1)]), None);
}

/// 019 chat.list: a row whose transcript read failed says why (`history_error`), and one whose state was not read (Pi
/// not set up) says that (`state_error`); a clean row has neither.
#[test]
fn a_list_row_says_which_read_failed() {
    let root=std::env::temp_dir().join(format!("dispatch-list-errors-{}",std::process::id()));
    std::fs::create_dir_all(root.join("transcript.jsonl")).unwrap();
    let mut backend=Backend::new();
    backend.summaries=Some(super::super::transcript::Manager::new_listing(std::sync::Arc::new(crate::parts::files::source::Native::default()),root.join("attachments"),Default::default(),"list-errors".into()));
    let mut claude=binding(1);claude.terminal=1;claude.session=Some("session".into());claude.transcript=Some(root.join("transcript.jsonl"));
    backend.bound(claude,api::ChatValue{key:"claude".into(),..Default::default()});
    let mut missing=binding(2);missing.terminal=2;
    backend.bound(missing,api::ChatValue{key:"pi".into(),setup:Some(super::super::pi::SETUP.into()),..Default::default()});
    let mut clean=binding(3);clean.terminal=3;clean.session=Some("clean".into());clean.transcript=Some(root.join("clean.jsonl"));
    std::fs::write(root.join("clean.jsonl"),b"").unwrap();
    backend.bound(clean,api::ChatValue{key:"claude".into(),..Default::default()});
    let key=transcript_key(&backend.live[&1]).unwrap();
    let history=backend.summaries.as_mut().unwrap();
    history.open(&api::ChatKeyTranscript{key:key.harness.clone(),path:key.path.clone(),session:key.session.clone(),earlier:None,child:api::ChatChild::Open}).unwrap();
    for _ in 0..2000 { history.step(0).unwrap(); if history.error(&key).is_some(){break} std::thread::sleep(std::time::Duration::from_millis(5)); }
    let rows=backend.list().chats.into_iter().map(|row|(row.chat,row.state_error.is_some(),row.history_error.is_some())).collect::<Vec<_>>();
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!(rows,[(1,false,true),(2,true,false),(3,false,false)]);
}

/// 019 Claude chat.limits: a read sets the hook's command as the session folder's status line; the session's run of it
/// answers the client with its windows and the folder's file is as it was; a read Claude never runs ends `expired`, the
/// file back too, and a second read of a folder under way is `busy`.
#[test]
fn a_claude_limits_read_is_answered_by_its_status_line_and_leaves_the_folder_as_it_was() {
    const SESSION:&str="00000000-0000-4000-8000-000000000001";
    let root=std::env::temp_dir().join(format!("dispatch-claude-read-{}",std::process::id()));
    let _=std::fs::remove_dir_all(&root);std::fs::create_dir_all(root.join(".claude")).unwrap();
    let settings=root.join(".claude/settings.local.json");std::fs::write(&settings,b"{\"model\":\"sonnet\"}").unwrap();
    let mut backend=Backend::new();backend.hook=Some("'/opt/dispatch-helper' hook claude".into());
    let mut claude=binding(1);claude.session=Some(SESSION.into());claude.directory=root.clone();
    backend.bound(claude,api::ChatValue{key:"claude".into(),..Default::default()});
    let replies=|backend:&Backend|backend.clients.get(&3).map(|client|client.replies.iter().cloned().collect::<Vec<_>>()).unwrap_or_default();
    assert!(backend.limits(3,10,100,1,0).unwrap());
    assert!(std::fs::read_to_string(&settings).unwrap().contains("'/opt/dispatch-helper' hook claude"));
    assert!(backend.limits(3,11,101,1,0).unwrap());
    assert!(matches!(&replies(&backend)[..],[(11,Outcome::Error(why))] if why.starts_with("busy:")));
    let window=api::ChatLimitWindow{name:"five_hour".into(),used:Some(42),resets_at:Some(1794866400),group:None};
    backend.status_line(Some(SESSION.into()),None,vec![window.clone()]).unwrap();
    assert_eq!(replies(&backend)[1],(10,Outcome::Ok(api::ChatLimits{windows:vec![window]}.encoded())));
    assert_eq!(std::fs::read(&settings).unwrap(),b"{\"model\":\"sonnet\"}");
    assert!(backend.limits(3,12,102,1,1_000).unwrap());
    backend.step(1_000+super::claude::limits::WAIT).unwrap();
    assert!(matches!(&replies(&backend)[2],(12,Outcome::Error(why)) if why.starts_with("expired:")));
    assert_eq!(std::fs::read(&settings).unwrap(),b"{\"model\":\"sonnet\"}");
    std::fs::remove_dir_all(&root).unwrap();
}

/// An Antigravity limits read runs the session's own agy as `agy usage --json` in the session's HOME, with its proxy
/// and none of its other variables (its API key), on the worker; the report's windows answer the call, and a second
/// read while one runs is `busy`.
#[test]
fn an_agy_limits_read_runs_the_sessions_own_agy_usage_in_its_home() {
    let home=std::env::temp_dir().join(format!("dispatch-agy-limits-{}",std::process::id()));
    let _=std::fs::remove_dir_all(&home);std::fs::create_dir_all(&home).unwrap();
    let program=crate::process::stand_in(&home,"agy");
    // The stand-in runs `usage` as a script where it starts (HOME): what it was given, then agy's report.
    std::fs::write(home.join("usage"),concat!("printf '%s|%s|%s|%s' \"$1\" \"$HOME\" \"$HTTPS_PROXY\" \"${GEMINI_API_KEY-unset}\" > ran\n",
        r#"printf '%s' '{"command":{"data":{"groups":[{"buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.25}]}]}}}'"#)).unwrap();
    let mut agent=std::process::Command::new(&program).arg("30").env("HOME",&home).env("HTTPS_PROXY","http://127.0.0.1:9")
        .env("GEMINI_API_KEY","fixture-key").spawn().unwrap();
    let mut backend=Backend::new();
    let mut session=binding(1);session.process=crate::process::identity(agent.id()).unwrap();session.directory=home.clone();
    backend.bound(session,api::ChatValue{key:"agy".into(),..Default::default()});
    let replies=|backend:&Backend|backend.clients.get(&3).map(|client|client.replies.iter().cloned().collect::<Vec<_>>()).unwrap_or_default();
    assert!(backend.limits(3,10,100,1,0).unwrap());
    assert!(backend.limits(3,11,101,1,0).unwrap());
    assert!(matches!(&replies(&backend)[..],[(11,Outcome::Error(why))] if why.starts_with("busy:")));
    let until=std::time::Instant::now()+std::time::Duration::from_secs(20);
    while replies(&backend).len()<2 {
        assert!(std::time::Instant::now()<until,"agy usage did not answer");std::thread::sleep(std::time::Duration::from_millis(5));backend.step(0).unwrap();
    }
    let window=api::ChatLimitWindow{name:"seven_day".into(),used:Some(75),resets_at:None,group:Some("Gemini".into())};
    assert_eq!(replies(&backend)[1],(10,Outcome::Ok(api::ChatLimits{windows:vec![window]}.encoded())));
    assert_eq!(std::fs::read_to_string(home.join("ran")).unwrap(),format!("--json|{}|http://127.0.0.1:9|unset",home.display()));
    agent.kill().unwrap();agent.wait().unwrap();std::fs::remove_dir_all(&home).unwrap();
}

/// Grok's the same way, with the folder of its own that the session uses.
#[test]
fn a_grok_limits_read_runs_the_sessions_own_grok_usage() {
    let home=std::env::temp_dir().join(format!("dispatch-grok-limits-{}",std::process::id()));
    let _=std::fs::remove_dir_all(&home);std::fs::create_dir_all(&home).unwrap();
    let program=crate::process::stand_in(&home,"grok");
    std::fs::write(home.join("usage"),concat!("printf '%s|%s|%s|%s' \"$1\" \"$HOME\" \"$GROK_HOME\" \"${XAI_API_KEY-unset}\" > ran\n",
        r#"printf '%s' '{"status":"ok","plan":"Pro","period":"weekly","usedPercent":42.5,"resetsAt":null}'"#)).unwrap();
    let mut agent=std::process::Command::new(&program).arg("30").env("HOME",&home).env("GROK_HOME","/work/grok").env("XAI_API_KEY","fixture-key").spawn().unwrap();
    let mut backend=Backend::new();
    let mut session=binding(1);session.process=crate::process::identity(agent.id()).unwrap();session.directory=home.clone();
    backend.bound(session,api::ChatValue{key:"grok".into(),..Default::default()});
    assert!(backend.limits(3,10,100,1,0).unwrap());
    let until=std::time::Instant::now()+std::time::Duration::from_secs(20);
    let reply=loop {
        if let Some(reply)=backend.clients.get_mut(&3).and_then(|client|client.replies.pop_front()){break reply}
        assert!(std::time::Instant::now()<until,"grok usage did not answer");std::thread::sleep(std::time::Duration::from_millis(5));backend.step(0).unwrap();
    };
    let window=api::ChatLimitWindow{name:"seven_day".into(),used:Some(43),resets_at:None,group:None};
    assert_eq!(reply,(10,Outcome::Ok(api::ChatLimits{windows:vec![window]}.encoded())));
    assert_eq!(std::fs::read_to_string(home.join("ran")).unwrap(),format!("--json|{}|/work/grok|unset",home.display()));
    agent.kill().unwrap();agent.wait().unwrap();std::fs::remove_dir_all(&home).unwrap();
}

/// A Claude agent and its chat as the hooks make them (019 interactions.rs): its hook's SessionStart makes the chat, `ask`
/// sends its question on hook connection `connection`; client 3 is connected and watches what the test says.
struct Hooked{folder:std::path::PathBuf,agent:std::process::Child,source:api::SshProcess,owner:api::SshProcess,backend:Backend}
impl Hooked {
    fn new(name:&str)->Self{
        let folder=std::env::temp_dir().join(format!("hook-{name}-{}",std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let program=crate::process::stand_in(&folder,"claude"); // a program named claude (process::stand_in)
        let agent=std::process::Command::new(&program).arg("30").spawn().unwrap();
        let source=crate::process::identity(agent.id()).unwrap();
        let owner=crate::process::identity(std::process::id()).unwrap();
        let mut backend=Backend::new();backend.attach(crate::parts::helper::Helper::fixture(false));
        backend.clients.insert(3,Client::default());
        Self{folder,agent,source,owner,backend}
    }
    fn ingest(&mut self,connection:u64,event:api::ChatHook,now:u64)->std::io::Result<Option<Outcome>>{
        let capability=b"capability".to_vec();
        let params=api::ChatIngestParams{capability:capability.clone(),source:self.source.clone(),agent:None,harness:"claude".into(),
            conversation:None,directory:Some(b"/".to_vec()),transcript:None,event};
        self.backend.ingest(connection,0,&self.source.clone(),&self.owner.clone(),&capability,params,now)
    }
    fn chat(&mut self)->u32{
        self.ingest(1,api::ChatHook::Observed(api::ChatHookObserved{kind:api::ChatHookKind::SessionStart,..Default::default()}),0).unwrap();
        self.backend.live.keys().copied().next().unwrap()
    }
    fn ask(&mut self,connection:u64,now:u64)->std::io::Result<Option<Outcome>>{
        self.ingest(connection,api::ChatHook::Question(api::ChatHookQuestion{interaction:api::ChatInteraction{id:"ask".into(),..Default::default()}}),now)
    }
    fn pending(&self,chat:u32,connection:u64)->bool{
        self.backend.live[&chat].value.interactions.iter().any(|interaction|interaction.id==format!("hook/{connection}/ask"))
    }
}
impl Drop for Hooked{fn drop(&mut self){let _=self.agent.kill();let _=self.agent.wait();let _=std::fs::remove_dir_all(&self.folder);}}

/// A Claude question whose chat no client has open goes to its terminal at once, as 0.1.9's (claude interactions.rs:388-390:
/// "Claude chat is closed"), whatever clients are connected: Claude asks there, and its row says so (attention).
#[test]
fn a_question_whose_chat_no_client_shows_goes_to_its_terminal() {
    let mut hooked=Hooked::new("unshown");
    let chat=hooked.chat();
    let answered=hooked.ask(2,0);
    assert!(matches!(answered,Ok(Some(Outcome::Ok(_)))),"answered at once, so Claude asks in its terminal: {answered:?}");
    assert!(!hooked.pending(chat,2),"no question waits");
}

/// A question a client shows waits for its answer while that client reopens the chat (it closes the old listing first)
/// and after it goes, as 0.1.9's: only at its time (180 s a question, interactions.rs:292-301) does one no client shows go to
/// its terminal (interactions.rs:434-456), not at a client's unwatch or end (WatchThreadBuilderTests.testRequestsQueueAndRoute
/// 3 in 15 saw it go 4 ms after it came).
#[test]
fn a_shown_question_waits_through_a_reopen_until_its_time() {
    let mut hooked=Hooked::new("shown");
    let chat=hooked.chat();
    hooked.backend.watch(3,[chat].into()).unwrap();
    assert!(matches!(hooked.ask(2,0),Ok(None)),"a shown question waits");
    hooked.backend.watch(3,BTreeSet::new()).unwrap();
    let reopening=hooked.pending(chat,2);
    hooked.backend.watch(3,[chat].into()).unwrap();
    hooked.backend.watch(3,BTreeSet::new()).unwrap();
    hooked.backend.clients.remove(&3);
    hooked.backend.step(179_999).unwrap();
    let before=hooked.pending(chat,2);
    hooked.backend.step(180_000).unwrap();
    let after=hooked.pending(chat,2);
    assert_eq!((reopening,before,after),(true,true,false),"(while reopened, before its time, at its time)");
}

/// A Claude question whose hook came through its chat's lease (discovery listed the session first, so the hook found the
/// lease in the published registry) keeps that lease while it waits: the hook's own spelling of its folder or transcript
/// cannot re-key the chat away from discovery's binding, or the next publication drops the lease and closes the hook
/// with the question unanswered (seen on iPhone: the approval reached the app and vanished ~10 ms later).
#[test]
fn a_leased_claude_question_keeps_its_lease_whatever_its_hook_calls_its_folder() {
    let folder=std::env::temp_dir().join(format!("hook-leased-{}",std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let program=crate::process::stand_in(&folder,"claude"); // a program named claude (process::stand_in)
    let mut agent=std::process::Command::new(&program).arg("30").spawn().unwrap();
    let source=crate::process::identity(agent.id()).unwrap();
    let owner=crate::process::identity(std::process::id()).unwrap();
    let session="11111111-1111-4111-8111-111111111111";
    let transcript=format!("/home/user/.claude/projects/-private-tmp-work/{session}.jsonl");
    // The hook names the folder the macOS way round (/tmp, discovery's /private/tmp), or leaves its transcript out.
    let mut results=Vec::new();
    for (directory,named) in [(&b"/tmp/work"[..],Some(transcript.clone())),(&b"/private/tmp/work"[..],None)] {
        let helper=crate::parts::helper::Helper::fixture(false);
        let mut backend=Backend::new();backend.attach(helper);backend.claude=None; // discovery's listing is given below
        backend.clients.insert(3,Client{watching:[1].into(),..Default::default()}); // its client shows the chat (else Terminal, 019)
        backend.native.as_ref().unwrap().borrow_mut().panes.insert(0,crate::native::Pane::external(String::new(),80,24));
        let listed=Binding{chat:1,terminal:0,process:source.clone(),session:Some(session.into()),
            transcript:Some(transcript.clone().into()),directory:"/private/tmp/work".into()};
        backend.bound(listed.clone(),api::ChatValue{key:"claude".into(),..Default::default()});
        backend.hooked=vec![listed];
        backend.step(0).unwrap();
        let leased=backend.native.as_ref().unwrap().borrow().hooks.descriptors();
        let capability=b"capability".to_vec();
        let question=api::ChatHookQuestion{interaction:api::ChatInteraction{id:"ask".into(),..Default::default()}};
        let params=api::ChatIngestParams{capability:capability.clone(),source:source.clone(),agent:None,harness:"claude".into(),
            conversation:Some(session.into()),directory:Some(directory.to_vec()),transcript:named.map(String::into_bytes),event:api::ChatHook::Question(question)};
        let answered=backend.ingest(1,0,&source,&owner,&capability,params,1);
        backend.step(2).unwrap();
        let pending=backend.live[&1].value.interactions.iter().any(|interaction|interaction.id=="hook/1/ask");
        let kept=backend.native.as_ref().unwrap().borrow().hooks.descriptors();
        results.push((matches!(answered,Ok(None)),pending,!leased.is_empty(),kept==leased));
    }
    let _=agent.kill();let _=agent.wait();let _=std::fs::remove_dir_all(&folder);
    assert_eq!(results,vec![(true,true,true,true);2],"(the hook waits, its question is pending, the lease was published, the lease stays)");
}

/// A scan that cannot read a live session's registration (Claude rewrites it as it asks for permission) leaves that
/// session listed: dropping it for one scan dropped its hook lease, which closed the hook with its question unanswered
/// (WatchThreadBuilderTests.testRequestsQueueAndRoute, 6 in 40: the lease went 5 ms after the question and came back).
#[test]
fn a_scan_that_misses_a_live_claude_session_keeps_its_hook_lease() {
    let folder=std::env::temp_dir().join(format!("hook-missed-{}",std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let program=crate::process::stand_in(&folder,"claude"); // a program named claude (process::stand_in)
    let mut agent=std::process::Command::new(&program).arg("30").spawn().unwrap();
    let source=crate::process::identity(agent.id()).unwrap();
    let owner=crate::process::identity(std::process::id()).unwrap();
    let session="22222222-2222-4222-8222-222222222222";
    let helper=crate::parts::helper::Helper::fixture(false);
    let mut backend=Backend::new();backend.attach(helper);backend.claude=None; // discovery's scans are given below
    backend.clients.insert(3,Client{watching:[1].into(),..Default::default()}); // its client shows the chat (else Terminal, 019)
    backend.native.as_ref().unwrap().borrow_mut().panes.insert(0,crate::native::Pane::external(String::new(),80,24));
    let listed=Binding{chat:1,terminal:0,process:source.clone(),session:Some(session.into()),
        transcript:Some(format!("/home/user/.claude/projects/-tmp-work/{session}.jsonl").into()),directory:"/tmp/work".into()};
    backend.bound(listed.clone(),api::ChatValue{key:"claude".into(),..Default::default()});
    backend.rehook(&[(1,listed)].into());
    backend.step(0).unwrap();
    let leased=backend.native.as_ref().unwrap().borrow().hooks.descriptors();
    let capability=b"capability".to_vec();
    let question=api::ChatHookQuestion{interaction:api::ChatInteraction{id:"ask".into(),..Default::default()}};
    let params=api::ChatIngestParams{capability:capability.clone(),source:source.clone(),agent:None,harness:"claude".into(),
        conversation:Some(session.into()),directory:Some(b"/tmp/work".to_vec()),transcript:None,event:api::ChatHook::Question(question)};
    let answered=backend.ingest(1,0,&source,&owner,&capability,params,1);
    backend.rehook(&BTreeMap::new());
    backend.step(2).unwrap();
    let kept=backend.native.as_ref().unwrap().borrow().hooks.descriptors();
    let pending=backend.live[&1].value.interactions.iter().any(|interaction|interaction.id=="hook/1/ask");
    let _=agent.kill();let _=agent.wait();let _=std::fs::remove_dir_all(&folder);
    assert_eq!((matches!(answered,Ok(None)),pending,!leased.is_empty(),kept==leased),(true,true,true,true),
        "(the hook waits, its question is pending, the lease was published, the lease stays through the missed scan)");
}

/// A Codex whose native server isn't reachable when it is bound (its control socket not there yet) is read from its
/// rollout alone, and still lists Codex's commands: they don't depend on the server (upstream harnesses/codex
/// harness.rs commands() ignores the binding), so the slash list and /btw, /side stay (iOS ChatRedesignTests
/// testReturnFromAHardwareKeyboardPicksTheLitSlashRowThenSends, testASideQuestionForksReadsAndEndsItsOwnConversation).
#[test]
fn a_codex_bound_before_its_native_server_answers_still_lists_its_commands() {
    let helper=crate::parts::helper::Helper::fixture(false);
    let mut backend=Backend::new();backend.attach(helper);
    let home=std::env::temp_dir().join(format!("dispatch-codex-home-{}",std::process::id()));
    let mut codex=binding(1);codex.process=crate::process::identity(std::process::id()).unwrap();
    codex.transcript=Some(home.join("sessions/2026/11/12/rollout-x.jsonl"));
    backend.bind(codex,api::ChatValue{harness:"Codex".into(),key:"codex".into(),..Default::default()},0).unwrap();
    let live=&backend.live[&1];
    assert_eq!(live.standalone,Ok(true),"no control socket: the rollout alone");
    for command in ["/btw","/side","/compact","/copy","/clear"] {
        assert!(live.value.commands.iter().any(|c|c==command),"{command} is listed: {:?}",live.value.commands);
    }
}

/// A Codex chat opened in a long turn has the turn whole from its App Server, and of the rollout only the recent page: the
/// turn's messages keep their places among what only the rollout has (reasoning, a compaction). The prompt, above the
/// page, went after the compaction.
#[test]
fn a_codex_turns_records_keep_their_order_when_the_rollout_page_starts_inside_it() {
    let record=|kind:u16,id:&str|::chat::Item{record:api::ChatRecord{id:id.into(),turn:Some("t".into()),kind:api::ChatKind(kind),
        text:if id.starts_with("compact"){"Conversation compacted".into()}else{format!("text of {id}")},completed:true,..Default::default()},..Default::default()};
    let shown=|page:&[::chat::Item],later:&[::chat::Item],turn:&[::chat::Item]|{
        let mut backend=Backend::new();let mut codex=binding(1);codex.session=Some("s".into());
        backend.bound(codex,api::ChatValue{key:"codex".into(),..Default::default()});
        let live=backend.live.get_mut(&1).unwrap();
        live.wanted.extend(page.iter().map(|item|item.record.id.clone()));
        live.rollout.receive(page,true,false);live.rollout.receive(later,true,false);
        live.merge.receive(turn,true,false);
        shown_records(live).into_iter().map(|(item,_)|item.record.id.clone()).collect::<Vec<_>>()
    };
    let page=[record(4,"think-2"),record(3,"say-2"),record(4,"think-3")];
    let later=[record(3,"say-3"),record(6,"compacted-line"),record(4,"think-4"),record(3,"say-4"),record(4,"think-5")];
    let turn=[record(0,"turn/started:t"),record(2,"prompt"),record(3,"say-1"),record(3,"say-2"),record(3,"say-3"),record(6,"compact-item"),record(3,"say-4"),record(3,"say-5")];
    let order=["turn/started:t","prompt","say-1","think-2","say-2","think-3","say-3","compacted-line","think-4","say-4","think-5","say-5"];
    assert_eq!(shown(&page,&later,&turn),order);
    // One the rollout has not yet comes last; without its own compaction line, the App Server's shows.
    assert_eq!(shown(&page,&[],&turn),["turn/started:t","prompt","say-1","think-2","say-2","think-3","say-3","compact-item","say-4","say-5"]);
    // The page has the turn's start and end under identities of its own, and a review ends before its turn does.
    let whole=[record(0,"line-1"),record(2,"prompt"),record(4,"think-1"),record(1,"line-7"),record(3,"say-1"),record(1,"line-9")];
    let turn=[record(0,"turn/started:t"),record(2,"prompt"),record(3,"say-1"),record(1,"turn/completed:t")];
    assert_eq!(shown(&whole,&[],&turn),["line-1","turn/started:t","prompt","think-1","line-7","say-1","line-9","turn/completed:t"]);
}

/// 019 Registered::limits: a read whose answer uses Claude's hooks is refused while muted or without hooks.configure.
#[test]
fn claude_limits_require_the_hook_grant_and_enabled_hooks_before_touching_settings() {
    for disabled in [true,false] {
        let mut backend=Backend::new();let mut claude=binding(1);claude.session=Some("session".into());
        backend.bound(claude,api::ChatValue{key:"claude".into(),..Default::default()});
        if disabled {backend.installs.insert("claude".into(),Installed::Off);}else{*backend.policy.borrow_mut()=Some(BTreeSet::from(["agent.inspect".into()]));}
        backend.limits(3,7,10,1,0).unwrap();
        assert!(matches!(backend.clients[&3].replies.front(),Some((7,Outcome::Error(why))) if why.starts_with("permission_denied:")));
        assert!(backend.claude_limits.is_empty());
    }
}

/// 0.1.9 follow.rs/history.rs goal(): every goal event a rollout gains sets the goal; a typed /goal clear has no
/// event (harness.rs menu()), so only the event it cleared stays cleared.
#[test]
fn a_codex_goal_set_again_after_its_clear_shows_though_it_is_the_same_goal() {
    let mut backend=Backend::new();
    let mut codex=binding(1);codex.session=Some("session".into());
    backend.bound(codex,api::ChatValue{harness:"Codex".into(),key:"codex".into(),..Default::default()});
    let goal=api::ChatGoal{objective:"Ship it".into(),status:"paused".into(),..Default::default()};
    let page=|event:u64|crate::chat::Parsed{value:api::ChatValue{goal:Some(goal.clone()),..Default::default()},goal:Some(event),..Default::default()};
    let live=backend.live.get_mut(&1).unwrap();
    live.read_goal(&page(10));
    assert_eq!(live.value.goal.as_ref(),Some(&goal));
    live.clear_goal();
    live.read_goal(&page(10));
    assert_eq!(live.value.goal,None,"the page read again still ends with the cleared event");
    live.read_goal(&page(20));
    assert_eq!(live.value.goal.as_ref(),Some(&goal),"the same goal set again is a new event");
}

/// An old terminal-menu frame must not hide an authoritative running turn.
/// Idle menus still ask for attention, and native RPC approval still takes priority.
#[test]
fn a_codex_turn_is_not_hidden_by_a_retained_terminal_menu() {
    let helper = crate::parts::helper::Helper::fixture(false);
    let mut backend = Backend::new();
    backend.attach(helper);
    let mut pane = crate::native::Pane::external(String::new(), 80, 24);
    let _ = pane.term.feed("Hooks\r\n\r\n  enter details · esc close".as_bytes());
    backend.native.as_ref().unwrap().borrow_mut().panes.insert(0, pane);
    let value = |busy: bool| api::ChatValue {
        key: "codex".into(), busy, activity: busy.then(|| "current-turn".into()), ..Default::default()
    };
    let state = |backend: &mut Backend| {
        backend.flush();
        let top = backend.live[&1].sender.state(&chat::Child::Top).unwrap();
        let value = api::ChatListing::decode(&top.bytes()).unwrap().value;
        (value.busy, value.attention)
    };
    backend.receive(Event::Bound { binding: binding(1), value: value(false) });
    // The active notification gets to Chat before the terminal's next snapshot is read.
    backend.receive(Event::Value { chat: 1, value: value(true) });
    backend.step(0).unwrap();
    let active = state(&mut backend);
    assert!(backend.surface(1).is_some(), "never type into the screen while it still shows a menu");
    backend.receive(Event::Value {
        chat: 1,
        value: api::ChatValue { attention: Some(codex::APPROVAL.into()), dialog: Some("approval".into()), ..value(true) },
    });
    backend.step(1).unwrap();
    assert_eq!(state(&mut backend), (true, Some(codex::APPROVAL.into())));
    backend.receive(Event::Value { chat: 1, value: value(false) });
    backend.step(2).unwrap();
    let idle = state(&mut backend);
    assert_eq!(active, (true, None), "a retained terminal menu is not an authoritative active-turn decision");
    assert!(!idle.0 && idle.1.as_deref().is_some_and(|s| s.contains("menu open in Terminal")));
}

fn said(id:&str,turn:&str,text:&str,completed:bool)->::chat::Item {
    ::chat::Item{record:api::ChatRecord{id:id.into(),turn:Some(turn.into()),kind:api::ChatKind::ASSISTANT,text:text.into(),completed,time_ms:Some(1),..Default::default()},..Default::default()}
}

/// Three Pi chats with a history each, their list and states open in one client.
fn listed()->(super::super::Chat,crate::surface::Out) {
    use crate::parts::Part;
    use messages::api::{Call,commands};
    let mut part=super::super::Chat::new(crate::parts::helper::Helper::fixture(false));
    {
        let mut backend=part.backend.borrow_mut();backend.listed=true;
        for chat in 1..=3u32 {
            let mut b=binding(chat);b.terminal=chat as u16;
            backend.bound(b,api::ChatValue{key:"pi".into(),..Default::default()});
            let items=(0..20).map(|i|said(&format!("{chat}-{i}"),&format!("t{i}"),&format!("answer {i} of chat {chat}"),true)).collect();
            backend.receive(Event::Records{chat,items,historical:true,earlier:false,reset:false});
        }
    }
    let mut out=crate::surface::Out::default();
    part.call(1,commands::ChatOpen::ID,&api::ChatOpenParams{object:1,key:api::ChatKey::List}.encoded(),0,&mut out);
    for chat in 1..=3u32 {
        part.call(u64::from(chat)*10,commands::ChatOpen::ID,&api::ChatOpenParams{object:chat*10,key:api::ChatKey::Chat(api::ChatKeyChat{chat})}.encoded(),0,&mut out);
        part.call(u64::from(chat)*10+1,commands::ChatOpen::ID,&api::ChatOpenParams{object:chat*10+1,key:api::ChatKey::Open(api::ChatKeyOpen{chat})}.encoded(),0,&mut out);
    }
    (part,out)
}

/// A pass in which nothing of the chats changed (a terminal printing is such a pass for them) reads no chat's records,
/// makes no list and tells nothing; a delta to one chat builds that chat once and tells its states and the list.
/// Each list row's record-made part is what the records say.
#[test]
fn an_unchanged_pass_reads_no_records_and_tells_nothing() {
    let (mut part,mut out)=listed();
    let lists=|out:&crate::surface::Out|out.envelopes.iter().filter(|e|matches!(e,api::Envelope::Notify(n) if matches!(api::Notify::read(n.part,n.notify,&n.data),Some(api::Notify::Chat(api::notify::Chat::List(_)))))).count();
    assert_eq!(lists(&out),1,"the list was told once");
    let (shown,told)=(SHOWN.with(std::cell::Cell::get),out.envelopes.len());
    let encoded=part.backend.borrow().listing().0;
    for pass in 1..=20 { part.changed(pass*100,&mut out); }
    assert_eq!((SHOWN.with(std::cell::Cell::get),out.envelopes.len(),part.backend.borrow().listing().0),(shown,told,encoded));
    part.backend.borrow_mut().receive(Event::Records{chat:2,items:vec![said("2-new","t20","streaming",false)],historical:false,earlier:false,reset:false});
    part.changed(3000,&mut out);
    assert_eq!(SHOWN.with(std::cell::Cell::get),shown+1,"one chat built once");
    let objects=out.envelopes[told..].iter().filter_map(|e|match e {api::Envelope::Notify(n)=>match api::Notify::read(n.part,n.notify,&n.data) {
        Some(api::Notify::Chat(api::notify::Chat::List(v)))=>Some(v.object),Some(api::Notify::Chat(api::notify::Chat::Listing(v)))=>Some(v.object),
        Some(api::Notify::Chat(api::notify::Chat::Records(v)))=>Some(v.object),_=>None},_=>None}).collect::<BTreeSet<_>>();
    assert_eq!(objects,BTreeSet::from([1,20,21]));
    let backend=part.backend.borrow();
    for live in backend.live.values() {
        let items=live.merge.records();
        assert_eq!(live.row,(last(&items).0,last(&items).1,reply_ms(&items)));
    }
}

/// Deltas to a chat's open message in one pass make one state; the delta hashes its own item only, none of the frozen
/// history; and a frozen record that changes after all starts the sender over.
#[test]
fn a_passes_deltas_build_once_and_a_changed_frozen_record_starts_over() {
    let mut backend=Backend::new();
    backend.bound(binding(1),api::ChatValue{key:"pi".into(),..Default::default()});
    let history=(0..50).map(|i|said(&format!("old-{i}"),&format!("t{i}"),&"history ".repeat(50),true)).collect();
    backend.receive(Event::Records{chat:1,items:history,historical:true,earlier:false,reset:false});
    backend.flush();
    let version=|backend:&Backend|backend.live[&1].sender.state(&::chat::Child::Top).map(|state|state.version());
    let (top,stamp)=(version(&backend),backend.live[&1].stamp);
    let (shown,digests)=(SHOWN.with(std::cell::Cell::get),crate::chat::DIGESTS.with(std::cell::Cell::get));
    let mut text=String::new();
    for delta in 0..100 {
        text.push_str(&format!("{delta} "));
        backend.receive(Event::Records{chat:1,items:vec![said("reply","t50",&text,false)],historical:false,earlier:false,reset:false});
    }
    assert_eq!(crate::chat::DIGESTS.with(std::cell::Cell::get)-digests,100,"each delta hashes the one item it changed");
    backend.flush();
    assert_eq!(SHOWN.with(std::cell::Cell::get)-shown,1,"one build for the pass");
    assert_eq!(version(&backend).map(|v|v-top.unwrap()),Some(1),"one new state");
    assert!(backend.live[&1].stamp>stamp);
    let frozen=backend.live[&1].frozen.clone();
    backend.receive(Event::Records{chat:1,items:vec![said("old-3","t3","corrected",true)],historical:true,earlier:false,reset:false});
    backend.flush();
    assert_ne!(backend.live[&1].frozen[3],frozen[3]);
    assert!(version(&backend).unwrap()<=2,"a changed frozen record starts a new sender");
}

/// Discovery binding a chat again with nothing new (each scan names every session it found) leaves it alone.
#[test]
fn an_unchanged_binding_builds_nothing() {
    let mut backend=Backend::new();
    let value=api::ChatValue{key:"claude".into(),busy:true,..Default::default()};
    backend.bound(binding(1),value.clone());backend.flush();
    let stamp=backend.live[&1].stamp;
    backend.bound(binding(1),value.clone());
    assert!(backend.dirty.is_empty());backend.flush();
    assert_eq!(backend.live[&1].stamp,stamp);
    backend.bound(binding(1),api::ChatValue{busy:false,..value});
    assert!(backend.dirty.contains(&1),"a changed value builds");
}

/// A fresh Claude's transcript names no model before its first reply: the chat takes the model and effort its screen
/// shows (its banner) meanwhile, keeps them through a page that still names none (the user's first message), and
/// follows the transcript once that names one. Without it the picker showed the agent's name in place of the model.
#[test]
fn a_fresh_claude_takes_its_model_from_its_banner_until_its_transcript_names_one() {
    let helper = crate::parts::helper::Helper::fixture(false);
    let mut backend = Backend::new();
    backend.attach(helper);
    let mut pane = crate::native::Pane::external(String::new(), 80, 24);
    let rule = "─".repeat(60);
    let screen = format!(" ▐▛███▜▌   Claude Code v2.1.352\r\n▝▜█████▛▘  Opus 5.5 with high effort · Claude Max\r\n  ▘▘ ▝▝    ~/work\r\n\r\n{rule}\r\n❯ \r\n{rule}\r\n  ? for shortcuts");
    let _ = pane.term.feed(screen.as_bytes());
    backend.native.as_ref().unwrap().borrow_mut().panes.insert(0, pane);
    let state = |backend: &mut Backend| {
        backend.flush();
        let top = backend.live[&1].sender.state(&chat::Child::Top).unwrap();
        let value = api::ChatListing::decode(&top.bytes()).unwrap().value;
        (value.model, value.effort)
    };
    let named = |model: &str, effort: Option<&str>| (Some(model.to_owned()), effort.map(str::to_owned));
    backend.receive(Event::Bound { binding: binding(1), value: api::ChatValue { key: "claude".into(), harness: "Claude Code".into(), ..Default::default() } });
    assert_eq!(state(&mut backend), (None, None));
    backend.step(0).unwrap();
    assert_eq!(state(&mut backend), named("claude-opus-5-5", Some("high")));
    // The first message is written: its page names no model yet, and the banner may have scrolled away.
    Backend::page(backend.live.get_mut(&1).unwrap(), false, &"one".to_string(), &crate::chat::Parsed::default());
    backend.rebuild(1);
    assert_eq!(state(&mut backend), named("claude-opus-5-5", Some("high")));
    // The first reply names the model: the transcript's from then on.
    let mut replied = crate::chat::Parsed::default();
    replied.value.model = Some("claude-sonnet-5-5".into());
    Backend::page(backend.live.get_mut(&1).unwrap(), false, &"two".to_string(), &replied);
    backend.rebuild(1);
    backend.step(1).unwrap();
    assert_eq!(state(&mut backend), named("claude-sonnet-5-5", None));
}
