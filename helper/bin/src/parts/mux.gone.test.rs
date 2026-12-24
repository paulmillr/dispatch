use super::*;

fn packet(value: notify::Mux) -> Envelope {
    let value = api::Notify::Mux(value);
    let (part, notify) = value.id();
    Envelope::Notify(EnvelopeNotify { route: 0, part, notify, data: value.encoded() })
}

/// A tmux backend whose control client ended with its last tree (a %exit that emptied it, or a client cut off) publishes
/// that tree and its gone in the same pass (Mux::values). Over UDP the receiver shows that tree, then the gone, as the
/// app link does: the gone does not take back the tree queued before it. Else a remote tmux's kill-server reached the
/// app as a gone over the tree before it, still showing the session (SSHLinux tmux teardown: a lost space kept, not closed).
#[test]
fn a_last_tree_published_with_its_gone_reaches_the_receiver_before_the_gone() {
    let (object, backend) = (5, 5);
    let mut receiver = Receiver::default();
    let open = commands::MuxOpen::command(api::MuxOpenParams { features: None, object, key: MuxKey::Backend(api::MuxKeyBackend { id: backend }) });
    let call = Envelope::Call(api::EnvelopeCall { route: 0, call: 1, part: PART, command: open.id().1, params: open.encoded() });
    assert_eq!(receiver.relay(call.clone()), Some(call));
    let mut state = State::new(Some(backend), 0);
    let mut pass = |step: &dyn Fn(&mut State, &mut Out)| {
        let mut out = Out::default(); out.peer = Peer::Udp;
        step(&mut state, &mut out);
        let mut calls = Out::default();
        let shown = out.envelopes.into_iter().flat_map(|e| receiver.heard(0, e, |route, command, params| calls.call(route, PART, command, params))).collect::<Vec<_>>();
        (shown, state.version)
    };
    let tree = api::MuxTree { sessions: vec![api::MuxSession { id: 6, name: "work".into(), ..Default::default() }], ..Default::default() };
    let (first, at) = pass(&|s, out| s.publish(object, Value::Tree(tree.clone()), 0, out));
    let (last, gone) = pass(&|s, out| { s.publish(object, Value::Tree(api::MuxTree::default()), 1, out); s.vanish(object, 1, out); });
    let shown = |version, tree| packet(notify::Mux::Tree(api::MuxTreeState { object, version, tree }));
    assert_eq!((first, last), (
        vec![shown(at, tree.clone())],
        vec![shown(gone - 1, api::MuxTree::default()), packet(notify::Mux::Gone(api::StateGone { object, version: gone }))],
    ));
}

/// A gone is delivered like a root: the receiver answers it with its have-set (holding no root: the ack) and the sender
/// sends it no more; until the ack comes it goes again, later each time (the ack lost: the receiver acks the resend); a
/// receiver that missed it (asking with the tree it holds) gets it back. Else a cut-off remote tmux's gone went out about
/// every 90 ms for as long as its object stayed open (trial-8: 215 times).
#[test]
fn a_gone_goes_again_until_the_receiver_acknowledges_it() {
    let (object, backend) = (5, 5);
    let mut receiver = Receiver::default();
    let open = commands::MuxOpen::command(api::MuxOpenParams { features: None, object, key: MuxKey::Backend(api::MuxKeyBackend { id: backend }) });
    receiver.relay(Envelope::Call(api::EnvelopeCall { route: 0, call: 1, part: PART, command: open.id().1, params: open.encoded() }));
    let mut state = State::new(Some(backend), 0);
    // What the sender sent, through the receiver: what it showed and what it sent back.
    let mut deliver = |envelopes: Vec<Envelope>| {
        let mut calls = Out::default();
        let shown = envelopes.into_iter().flat_map(|e| receiver.heard(0, e, |route, command, params| calls.call(route, PART, command, params))).collect::<Vec<_>>();
        let sent = calls.envelopes.into_iter().map(|e| {
            let Envelope::Call(c) = e else { unreachable!("the receiver only calls") };
            let Some(api::Command::Mux(c)) = api::Command::read(PART, c.command, &c.params) else { unreachable!("a mux recovery call reads") };
            requested(c).expect("a mux recovery call is a state command")
        }).collect::<Vec<_>>();
        (shown, sent)
    };
    let step = |state: &mut State, f: &dyn Fn(&mut State, &mut Out)| { let mut out = Out::default(); out.peer = Peer::Udp; f(state, &mut out); out.envelopes };
    let tree = api::MuxTree { sessions: vec![api::MuxSession { id: 6, name: "work".into(), ..Default::default() }], ..Default::default() };
    let (_, acks) = deliver(step(&mut state, &|s, out| s.publish(object, Value::Tree(tree.clone()), 0, out)));
    let held = acks.last().expect("a completed tree is acknowledged").clone();
    let acked = acks.into_iter().map(|c| step(&mut state, &|s, out| s.sync(object, c.clone(), 1, out))).collect::<Vec<_>>();
    let gone = step(&mut state, &|s, out| s.vanish(object, 2, out));
    let first = deliver(gone.clone());
    // The ack is lost: the gone goes again once due, a wait later each time.
    let due = |state: &State| state.resend.deadline();
    let (at, mut resent) = (due(&state), Vec::new());
    for _ in 0..2 { let now = due(&state).expect("an unacknowledged gone is due again"); resent.push((now, step(&mut state, &|s, out| s.poll(object, now, out)))); }
    let again = deliver(resent[1].1.clone());
    let now = resent[1].0;
    let after = again.1.iter().map(|c| step(&mut state, &|s, out| s.sync(object, c.clone(), now, out))).collect::<Vec<_>>();
    let acknowledged = due(&state);
    let recovered = step(&mut state, &|s, out| s.sync(object, held.clone(), now + 1, out));
    let gone_piece = packet(notify::Mux::Gone(api::StateGone { object, version: state.version }));
    let ack = state::Command::Have(api::StateHaveParams { object, root: Vec::new(), count: 1, held: vec![(0, 1)] });
    assert_eq!(acked, vec![Vec::<Envelope>::new(), Vec::new()]);
    assert_eq!((gone, first), (vec![gone_piece.clone()], (vec![gone_piece.clone()], vec![ack.clone()])));
    let (first_at, second_at) = (resent[0].0, resent[1].0);
    assert!(at == Some(first_at) && second_at - first_at > first_at - 2, "the resend waits longer each time: {at:?} {first_at} {second_at}");
    assert_eq!((resent.into_iter().map(|(_, e)| e).collect::<Vec<_>>(), again, after, acknowledged), (
        vec![vec![gone_piece.clone()], vec![gone_piece.clone()]],
        (Vec::new(), vec![ack]),
        vec![Vec::<Envelope>::new()],
        None,
    ));
    assert_eq!(recovered, vec![gone_piece]);
}

/// A stopped Herdr server stays visible offline, but a verified new owner of its socket retires its old view.
#[test]
fn a_lost_herdr_backend_publishes_its_empty_tree_once_on_clean_replacement() {
    let mut state=State::new(Some(5),0);
    let tree=Value::Tree(api::MuxTree{sessions:vec![api::MuxSession{id:6,..Default::default()}],..Default::default()});
    let empty=Value::Tree(api::MuxTree::default());
    let mut out=Out::default();
    state.observe(5,tree.clone(),false,false,0,&mut out);
    out.envelopes.clear();
    state.observe(5,tree,true,false,1,&mut out);
    out.envelopes.clear();
    state.observe(5,empty.clone(),true,false,2,&mut out);
    assert!(out.envelopes.is_empty(),"Unverified loss keeps the last view");
    state.observe(5,empty.clone(),true,true,3,&mut out);
    let notices=out.envelopes.iter().filter_map(|e|match e{Envelope::Notify(n)=>api::Notify::read(n.part,n.notify,&n.data),_=>None}).collect::<Vec<_>>();
    assert!(matches!(notices.as_slice(),[api::Notify::Mux(notify::Mux::Tree(t)),api::Notify::Mux(notify::Mux::Gone(_))] if t.tree.sessions.is_empty()),"The replaced server's view must empty before its gone: {notices:?}");
    out.envelopes.clear();
    state.observe(5,empty,true,true,4,&mut out);
    assert!(out.envelopes.is_empty(),"Clean retirement publishes once");
}
