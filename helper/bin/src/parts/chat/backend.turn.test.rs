//! Two helpers of one account at one tmux agent (`Backend::turn`), as a Mac's and a phone's.
use super::*;
use crate::chat::{Binding,Event};

/// A helper with a claude chat whose terminal belongs to `kind`: its agent is `pid`, the same for each.
fn device(kind:&str,pid:u32)->(Backend,Binding) {
    let helper=crate::parts::helper::Helper::fixture(false);
    let terminal=helper.native().borrow_mut().model.backend("turn",mux::Backend{kind:kind.into(),external:true,..Default::default()});
    let mut backend=Backend::new();backend.attach(helper);
    let binding=Binding{chat:1,terminal,process:api::SshProcess{pid,..Default::default()},session:None,transcript:None,directory:"/".into()};
    backend.receive(Event::Bound{binding:binding.clone(),value:api::ChatValue{key:"claude".into(),..Default::default()}});
    backend.clients.insert(3,Client::default());backend.requests.insert(7,(3,70,"chat.command"));
    (backend,binding)
}

#[test]
fn helpers_take_turns_at_a_tmux_agent() {
    let ((mut mac,at),(mut phone,_))=(device("tmux",4_100_001),device("tmux",4_100_001));
    assert!(mac.turn(&at,0));assert!(mac.turn(&at,1),"its own stays its own");
    assert!(!phone.turn(&at,0),"the other waits");
    mac.turns_over();
    assert!(!phone.turn(&at,AGAIN-1),"it asks again only after a moment");
    assert!(phone.turn(&at,AGAIN));
    assert!(!mac.turn(&at,AGAIN),"now the first waits");
}

#[test]
fn a_helper_that_froze_while_typing_holds_nobody_for_good() {
    let ((mut frozen,at),(mut phone,_))=(device("tmux",4_100_002),device("tmux",4_100_002));
    assert!(frozen.turn(&at,0));
    assert!(!phone.turn(&at,5));assert!(!phone.turn(&at,5+TURN-1));
    assert!(phone.turn(&at,5+TURN+AGAIN));
}

#[test]
fn a_walk_that_waits_for_the_user_keeps_no_turn() {
    let ((mut mac,at),(mut phone,_))=(device("tmux",4_100_003),device("tmux",4_100_003));
    let walk=Navigation{agy:Default::default(),grok:Default::default(),menu:Menu::Input(claude::menu::Goal::Stop),walk:Default::default(),submitted:false,typed:false,identifying:false};
    mac.controls.insert(1,Control::new(9,at.clone(),walk,0));
    assert!(mac.turn(&at,0));mac.turns_over();
    assert!(!phone.turn(&at,0),"a walk keeps it between its keys");
    mac.controls.get_mut(&1).unwrap().asked=true;mac.turns_over();
    assert!(phone.turn(&at,AGAIN));
}

#[test]
fn a_native_terminal_is_its_helpers_alone() {
    let ((mut one,at),(mut other,_))=(device("native",4_100_004),device("native",4_100_004));
    assert!(one.turn(&at,0)&&other.turn(&at,0));assert!(one.turns.is_empty());
}

/// Input that waits for its turn is typed by nobody yet: a helper that closes says so, and does not wait for it.
#[test]
fn input_waits_for_its_turn_untyped() {
    let ((mut mac,at),(mut phone,_))=(device("tmux",4_100_005),device("tmux",4_100_005));
    assert!(mac.turn(&at,0));
    phone.input(7,1,codex::native::menu::Input::Line("/new".into()),None,0).unwrap();
    phone.step(0).unwrap();phone.step(AGAIN).unwrap();
    assert!(phone.clients[&3].replies.is_empty()&&phone.written.len()==1,"it waits");
    assert_eq!(phone.written.values().map(|pending|(pending.begun,pending.wait)).collect::<Vec<_>>(),[(false,Some(AGAIN+AGAIN))]);
    assert!(!phone.typing(),"nothing of it is typed");
    phone.retire().unwrap();phone.step(AGAIN+1).unwrap();
    let [(70,Outcome::Ok(bytes))]=phone.clients.get_mut(&3).unwrap().replies.make_contiguous() else{panic!("one answer")};
    let mut expected=Vec::new();api::ChatOutcome::Sent(api::ChatSent{written:false,uncertain:false,reason:Some(std::io::Error::from(std::io::ErrorKind::BrokenPipe).to_string())}).write(&mut expected);
    assert_eq!(*bytes,expected);
}
