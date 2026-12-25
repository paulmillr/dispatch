//! A chat's end against what is still in flight to it (kept apart: backend.test.rs needs the capture feature).
use super::*;
use crate::chat::{Binding,Event};

fn binding(chat:u32)->Binding{Binding{chat,terminal:0,process:api::SshProcess{pid:chat,..Default::default()},session:None,transcript:None,directory:"/".into()}}

/// An agent that ends while a submission to it is in flight (an /exit pasted, its Return still to come) ends in Chat
/// only after that submission's result went out: Chat counts an exit seen first as the command delivered and drops its
/// draft (SSHSubmission testTmuxExitCommandRechecksOwnershipBeforeReturn, upstream's own test: "The agent's exit
/// reaches Chat on its own, after the submission settles"). Each value is (results the client got, chat retired) after
/// the agent's end, then after each pass: the result in one pass, the end in the next.
#[test]
fn an_agent_that_ends_during_a_submission_ends_after_its_result() {
    // Its Return waits after the paste: a tmux paste's settle, or a native paste's drain (the agent reading it, its owner
    // checked each poll).
    for (settle,drain) in [(100,None),(0,Some(DRAIN))] {
        let helper=crate::parts::helper::Helper::fixture(false);
        let mut backend=Backend::new();backend.attach(helper);
        backend.receive(Event::Bound{binding:binding(1),value:api::ChatValue{key:"codex".into(),..Default::default()}});
        backend.clients.insert(3,Client::default());backend.requests.insert(7,(3,70,"chat.command"));
        backend.written.insert(1,Written{call:7,chat:1,pane:0,token:1,length:0,control:None,command:true,binding:binding(1),owner:None,
            input:VecDeque::from([codex::native::menu::Input::Key(term::Key::Enter)]),typed:true,settle,drain,settled:false,rpc:false,result:None,wait:None,moved:0,left:usize::MAX,begun:true});
        let observe=|backend:&Backend|(backend.clients[&3].replies.iter().map(|(call,_)|*call).collect::<Vec<_>>(),backend.live[&1].retired);
        backend.expire(vec![1]);let mut seen=vec![observe(&backend)];
        for _ in 0..2 {backend.step(0).unwrap();seen.push(observe(&backend));}
        assert_eq!(seen,vec![(vec![],false),(vec![70],false),(vec![70],true)],"settle {settle}, drain {drain:?}");
    }
}
