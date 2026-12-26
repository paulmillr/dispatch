use super::*;
use std::path::PathBuf;

#[test]
fn standalone_receiver_rebuilds_recorded_values_on_its_own_route() {
    let mut receiver = Receiver::default();
    let mut calls = Out::default();
    for expected in recorded() {
        let (object, value) = carrier(expected.clone());
        let command = commands::MuxOpen::command(api::MuxOpenParams { features: None, object, key: value.key.clone() });
        let envelope = Envelope::Call(api::EnvelopeCall { route: 0, call: 1, part: PART, command: command.id().1, params: command.encoded() });
        assert_eq!(receiver.relay(envelope.clone()), Some(envelope));
        let mut state = state::State::new(0, &[]);
        let mut shown = Vec::new();
        for piece in state.send(object, &value.encoded(), Recovery::Ask).into_iter().rev() {
            shown.extend(receiver.heard(0, packet(0, carry(piece)), |route, command, params| calls.call(route, PART, command, params)));
        }
        assert_eq!(shown, [packet(0, expected)]);
    }
    let result = Envelope::Result(api::EnvelopeResult { route: 0, call: u64::MAX, outcome: Outcome::Error("command failed".into()) });
    assert_eq!(receiver.heard(0, result.clone(), |route, command, params| calls.call(route, PART, command, params)), [result]);
}

#[cfg(feature = "local")]
#[test]
fn recovery_uses_the_shared_factor_and_measured_timeout() {
    if isolation::isolated() { return; }
    let mut sender = parent("timing");
    let mut out = Out::default();
    out.peer = Peer::Udp;
    out.timing.observe(Some(250));
    out.timing.set(true);
    let mut state = State::new(None, 0);
    state.publish(0, Value::Backends(api::MuxBackends { multiplexers: vec![], backends: vec![], ..Default::default() }), 100, &mut out);
    sender.0.states.insert(0, state);
    let mut waits = vec![sender.0.deadline(100)];
    out.envelopes.clear();
    out.timing.set(false);
    sender.0.step(200, &[], &mut out).unwrap();
    waits.push(sender.0.deadline(200));
    out.timing.observe(Some(1000));
    out.timing.set(true);
    sender.0.step(300, &[], &mut out).unwrap();
    waits.push(sender.0.deadline(300));
    assert_eq!((waits, out.envelopes), (vec![Some(600), Some(350), Some(2100)], vec![]));
}

struct Parent(Mux, Option<PathBuf>);

impl Drop for Parent {
    fn drop(&mut self) {
        if let Some(root) = &self.1 { std::fs::remove_dir_all(root).unwrap(); }
    }
}

fn parent(name: &str) -> Parent {
    #[cfg(feature = "local")]
    {
        let _ = name;
        let helper = Helper::fixture(false);
        let client = Client::new(&helper);
        let mut mux = Mux::new(helper, Default::default(), client).unwrap();
        mux.held = true;
        Parent(mux, None)
    }
    #[cfg(not(feature = "local"))]
    { let _ = name; Parent(Mux::default(), None) }
}

/// Typed catalog and tree states exercise multi-chunk transfer and replacement without captured bytes.
fn recorded() -> Vec<api::notify::Mux> {
    let mut states = Vec::new();
    for version in 1..=2 {
        states.push(notify::Mux::Backends(api::MuxBackendsState { object: 0, version,
            backends: api::MuxBackends { failure: Some(api::MuxStartupFailure { message: format!("catalog-{version} ").repeat(600), ..Default::default() }), ..Default::default() } }));
        states.push(notify::Mux::Tree(api::MuxTreeState { object: 1, version,
            tree: api::MuxTree { key: Some(format!("tree-{version} ").repeat(600)), ..Default::default() } }));
    }
    states
}

fn carrier(value: notify::Mux) -> (u32, api::MuxValue) {
    let (object, key, update) = match value {
        notify::Mux::Backends(value) => (value.object, MuxKey::Backends, api::MuxUpdate::Backends(api::MuxUpdateBackends { value })),
        notify::Mux::Tree(value) => (value.object, MuxKey::Backend(api::MuxKeyBackend { id: value.object.try_into().unwrap() }), api::MuxUpdate::Tree(api::MuxUpdateTree { value })),
        _ => unreachable!(),
    };
    (object, api::MuxValue { key, update })
}

fn packet(route: u64, value: notify::Mux) -> Envelope {
    let value = api::Notify::Mux(value);
    let (part, notify) = value.id();
    Envelope::Notify(EnvelopeNotify { route, part, notify, data: value.encoded() })
}

fn open(parent: &mut Mux, route: u64, object: u32, key: MuxKey) {
    let relay = route.max(1);
    let command = commands::MuxOpen::command(api::MuxOpenParams { features: None, object, key });
    let envelope = Envelope::Call(api::EnvelopeCall { route: relay, call: 1, part: PART, command: command.id().1, params: command.encoded() });
    assert_eq!(parent.relay(envelope.clone(), 0, &mut Out::default()), Some(envelope));
    if route == 0 {
        let h = parent.receiver.hosts.hosts.remove(&(relay, object)).unwrap();
        parent.receiver.hosts.hosts.insert((0, object), h);
    }
}

/// Also runs in the iPhone build: its actual Part::heard rebuilds each recorded value once, on the route opened.
#[test]
fn recorded_values_rebuild_in_any_order_without_crossing_routes() {
    if isolation::isolated() { return; }
    let mut parent = parent("routes");
    let mut out = Out::default();
    let mut pieces = state::State::new(0, &[]);
    for expected in recorded() {
        let (object, value) = carrier(expected.clone());
        for route in [7, 19] { open(&mut parent.0, route, object, value.key.clone()); }
        let mut incoming = pieces.send(object, &value.encoded(), Recovery::Ask);
        // Reopening starts a fresh receiver even if the recorded value repeats unchanged.
        if incoming.is_empty() { incoming = pieces.push(object, &vec![(0, pieces.len() as u64)]); }
        let mut shown = Vec::new();
        for piece in incoming.into_iter().rev() {
            for route in [19, 7, 19, 7] {
                shown.extend(parent.0.heard(route, packet(route, carry(piece.clone())), 0, &mut out));
            }
        }
        assert_eq!(shown, [packet(19, expected.clone()), packet(7, expected)]);
        parent.0.end(0);
    }
}

#[cfg(feature = "local")]
fn send(sender: &mut Mux, expected: notify::Mux, now: u64) -> Vec<Envelope> {
    let (object, _) = carrier(expected.clone());
    let (backend, version, value) = match expected {
        notify::Mux::Backends(v) => (None, v.version, Value::Backends(v.backends)),
        notify::Mux::Tree(v) => (Some(object.try_into().unwrap()), v.version, Value::Tree(v.tree)),
        _ => unreachable!(),
    };
    let state = sender.states.entry(object).or_insert_with(|| State::new(backend, sender.version));
    state.version = version - 1;
    let mut out = Out::default(); out.peer = Peer::Udp;
    state.publish(object, value, now, &mut out);
    sender.version = sender.version.max(state.pieces.version());
    out.envelopes
}

#[cfg(feature = "local")]
fn exchange(sender: &mut Mux, parent: &mut Mux, down: Vec<Envelope>, now: u64, calls: &mut Out) -> (Vec<Envelope>, Vec<Envelope>) {
    let shown = down.into_iter().flat_map(|piece| parent.heard(0, piece, now, calls)).collect();
    let mut replies = Out::default(); replies.peer = Peer::Udp;
    for call in std::mem::take(&mut calls.envelopes) {
        let Envelope::Call(call) = call else { panic!("the parent emits recovery calls"); };
        sender.call(call.call, call.command, &call.params, now, &mut replies);
    }
    let mut down = Vec::new();
    for reply in replies.envelopes {
        if matches!(reply, Envelope::Result(_)) { assert_eq!(parent.heard(0, reply, now, calls), []); }
        else { down.push(reply); }
    }
    (shown, down)
}

/// Recovery receipts stop state retransmission; installed-backend queries have independent deadlines.
#[cfg(feature = "local")]
fn recovery_deadline(sender: &Mux) -> Option<u64> {
    sender.states.values().filter(|s| !s.paused).filter_map(|s| s.resend.deadline()).min()
}

/// The real mux sender and parent with datagram loss, duplicates and arbitrary order. Recovery calls/results use
/// the reliable command path; the state datagrams alone go through the lossy link. A push lost whole recovers too.
#[cfg(feature = "local")]
#[test]
fn recorded_values_recover_after_loss_and_stop_after_acknowledgement() {
    if isolation::isolated() { return; }
    let (mut sender, mut parent) = (parent("sender"), parent("receiver"));
    let mut calls = Out::default();
    for (index, expected) in recorded().into_iter().enumerate() {
        let (object, value) = carrier(expected.clone());
        open(&mut parent.0, 0, object, value.key);
        let mut down = send(&mut sender.0, expected.clone(), 0);
        for envelope in &down {
            let mut bytes = Vec::new();
            messages::wire::sized(&mut bytes, |out| envelope.write(out));
            assert!(bytes.len() + 28 <= state::DATAGRAM);
        }
        if index % 2 == 0 { down.clear(); }
        let link = state::link::Link { loss: 35, double: 80, delay: 40, spoil: 0 };
        let mut rng = state::link::Rng(index as u64);
        let (mut late, mut shown) = (Vec::new(), Vec::new());
        for round in 0..256 {
            let now = round * 1_000;
            let mut out = Out::default(); out.peer = Peer::Udp;
            sender.0.step(now, &[], &mut out).unwrap();
            down.extend(out.envelopes);
            let incoming = link.carry(&mut rng, down, &mut late, |_, _| {});
            let (updates, next) = exchange(&mut sender.0, &mut parent.0, incoming, now, &mut calls);
            shown.extend(updates);
            down = next;
            if recovery_deadline(&sender.0).is_none() && down.is_empty() && late.is_empty() { break; }
        }
        assert_eq!(shown, [packet(0, expected)]);
        assert_eq!((recovery_deadline(&sender.0), parent.0.receiver.hosts.requests.len(), down, late), (None, 0, vec![], vec![]));
        parent.0.end(0);
        sender.0.states.clear();
    }
}

#[test]
fn closed_and_reopened_objects_do_not_show_the_previous_key() {
    if isolation::isolated() { return; }
    let mut parent = parent("reopen");
    let expected = recorded().into_iter().find(|v| matches!(v, notify::Mux::Tree(_))).unwrap();
    let (object, value) = carrier(expected);
    let mut state = state::State::new(0, &[]);
    let old = state.send(object, &value.encoded(), Recovery::Ask);
    open(&mut parent.0, 1, object, value.key.clone());
    assert_eq!(parent.0.heard(1, packet(1, carry(old[0].clone())), 0, &mut Out::default()), []);
    open(&mut parent.0, 1, object, MuxKey::Backends);
    for piece in &old { assert_eq!(parent.0.heard(1, packet(1, carry(piece.clone())), 0, &mut Out::default()), []); }
    let close = commands::MuxClose::command(api::MuxCloseParams { object });
    parent.0.relay(Envelope::Call(api::EnvelopeCall { route: 1, call: 2, part: PART, command: close.id().1, params: close.encoded() }), 0, &mut Out::default());
    assert!(parent.0.receiver.hosts.hosts.is_empty());
    for piece in old { assert_eq!(parent.0.heard(1, packet(1, carry(piece)), 0, &mut Out::default()), []); }
}

#[cfg(feature = "local")]
#[test]
fn a_new_value_overtakes_incomplete_old_chunks() {
    if isolation::isolated() { return; }
    let (mut sender, mut parent) = (parent("new-sender"), parent("new-parent"));
    let mut values = recorded().into_iter().filter(|v| matches!(v, notify::Mux::Backends(_)));
    let first = values.next().unwrap();
    let expected = values.next().unwrap();
    let (object, value) = carrier(first.clone());
    open(&mut parent.0, 0, object, value.key);
    let old = send(&mut sender.0, first, 0);
    let mut calls = Out::default();
    assert_eq!(parent.0.heard(0, old[0].clone(), 0, &mut calls), []);
    let mut down = send(&mut sender.0, expected.clone(), 1_000);
    down.insert(1, old[1].clone());
    down.extend(old);
    let mut shown = Vec::new();
    for round in 1..64 {
        let now = round * 1_000;
        let mut out = Out::default(); out.peer = Peer::Udp;
        sender.0.step(now, &[], &mut out).unwrap();
        down.extend(out.envelopes);
        let (updates, next) = exchange(&mut sender.0, &mut parent.0, down, now, &mut calls);
        shown.extend(updates);
        down = next;
        if down.is_empty() && recovery_deadline(&sender.0).is_none() { break; }
    }
    assert_eq!((shown, recovery_deadline(&sender.0), down), (vec![packet(0, expected)], None, vec![]));
}

#[cfg(feature = "local")]
#[test]
fn paused_transfers_keep_the_latest_value_and_closed_objects_are_gone() {
    if isolation::isolated() { return; }
    let mut sender = parent("pause");
    let mut values = recorded().into_iter().filter(|v| matches!(v, notify::Mux::Backends(_)));
    let first = values.next().unwrap();
    let expected = values.next().unwrap();
    let (object, _) = carrier(first.clone());
    let mut out = Out::default(); out.peer = Peer::Udp;
    out.envelopes = send(&mut sender.0, first, 0);
    sender.0.call(11, commands::MuxCancel::ID, &api::StateCancelParams { object }.encoded(), 0, &mut out);
    let result = |call| Envelope::Result(api::EnvelopeResult { route: 0, call, outcome: Outcome::Ok(Vec::new()) });
    assert_eq!(out.envelopes, [result(11)]);
    assert_eq!((send(&mut sender.0, expected.clone(), 0), sender.0.deadline(0), sender.0.states[&object].paused), (vec![], None, true));
    out.envelopes.clear();
    sender.0.call(12, commands::MuxHave::ID, &api::StateHaveParams { object, ..Default::default() }.encoded(), 1_000, &mut out);
    let mut replica = state::Replica::default();
    for envelope in out.envelopes {
        if let Envelope::Notify(n) = envelope {
            let Some(api::Notify::Mux(n)) = api::Notify::read(n.part, n.notify, &n.data) else { unreachable!() };
            replica.apply(carried(n).unwrap());
        }
    }
    assert_eq!(api::MuxValue::decode(&replica.state().unwrap().bytes()), Some(carrier(expected).1));
    let version = sender.0.version + 1;
    let mut out = Out::default(); out.peer = Peer::Udp;
    sender.0.call(13, commands::MuxClose::ID, &api::MuxCloseParams { object }.encoded(), 1_000, &mut out);
    sender.0.call(14, commands::MuxHave::ID, &api::StateHaveParams { object, ..Default::default() }.encoded(), 1_000, &mut out);
    assert_eq!((out.envelopes, sender.0.states.len(), sender.0.deadline(1_000)), (vec![result(13), packet(0, notify::Mux::Gone(api::StateGone { object, version })), result(14)], 0, None));
}

#[test]
fn a_closed_transfer_drops_its_queued_calls_and_late_results() {
    if isolation::isolated() { return; }
    let mut parent = parent("late");
    let (object, value) = carrier(recorded().remove(0));
    open(&mut parent.0, 1, object, value.key.clone());
    let mut state = state::State::new(0, &[]);
    let pieces = state.send(object, &value.encoded(), Recovery::Ask);
    assert_eq!(parent.0.heard(1, packet(1, carry(pieces[0].clone())), 0, &mut Out::default()), []);
    let call = *parent.0.receiver.hosts.requests.keys().next().unwrap();
    let close = commands::MuxClose::command(api::MuxCloseParams { object });
    parent.0.relay(Envelope::Call(api::EnvelopeCall { route: 1, call: 2, part: PART, command: close.id().1, params: close.encoded() }), 0, &mut Out::default());
    let late = Envelope::Call(api::EnvelopeCall { route: 1, call, part: PART, command: commands::MuxHave::ID, params: api::StateHaveParams { object, ..Default::default() }.encoded() });
    let result = Envelope::Result(api::EnvelopeResult { route: 1, call, outcome: Outcome::Ok(Vec::new()) });
    assert_eq!((parent.0.heard(1, result, 0, &mut Out::default()), parent.0.relay(late, 0, &mut Out::default()), parent.0.receiver.hosts.hosts.len(), parent.0.receiver.hosts.requests.len()), (vec![], None, 0, 0));
}
