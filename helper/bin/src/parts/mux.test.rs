use super::*;

/// A split left visible after a sibling is hidden keeps its divider's number in the full layout: the app's divider
/// drags name the same split either way.
#[test]
fn visible_dividers_keep_full_layout_identity_after_a_sibling_is_hidden() {
    let leaf = |id, x, y, cols, rows| mux::Layout { x, y, cols, rows, cell: mux::Cell::Pane(id) };
    let nested = mux::Layout { x: 41, y: 0, cols: 39, rows: 10, cell: mux::Cell::Split(mux::Axis::Rows, vec![leaf(2, 41, 0, 39, 4), leaf(3, 41, 5, 39, 5)]) };
    let full = mux::Layout { x: 0, y: 0, cols: 80, rows: 10, cell: mux::Cell::Split(mux::Axis::Columns, vec![leaf(1, 0, 0, 40, 10), nested]) };
    let paths = full.paths();
    assert_eq!(paths, BTreeMap::from([(1, vec![0]), (2, vec![0, 1]), (3, vec![0, 1])]));
    let visible = full.retain(&mut |id| id != 1).unwrap();
    let leaf = |id, x, y, cols, rows| api::MuxLayout { x, y, cols, rows, cell: api::MuxCell::Pane(api::MuxCellPane { id }), divider: None };
    let nested = api::MuxCell::Split(api::MuxCellSplit { axis: api::MuxAxis::ROWS, children: vec![leaf(2, 41, 0, 39, 4), leaf(3, 41, 5, 39, 5)] });
    assert_eq!(layout(&full, &paths), api::MuxLayout { x: 0, y: 0, cols: 80, rows: 10, divider: Some(0), cell: api::MuxCell::Split(api::MuxCellSplit {
        axis: api::MuxAxis::COLUMNS, children: vec![leaf(1, 0, 0, 40, 10), api::MuxLayout { x: 41, y: 0, cols: 39, rows: 10, cell: nested.clone(), divider: Some(1) }],
    }) });
    assert_eq!(layout(&visible, &paths), api::MuxLayout { x: 0, y: 0, cols: 80, rows: 10, cell: nested, divider: Some(1) });
}

/// Over UDP the mux values go only as recoverable state pieces, never as plain mux.backends or mux.tree notifications.
#[test]
fn udp_starts_a_recoverable_mux_state() {
    if isolation::isolated() { return; }
    let helper = Helper::fixture(false);
    let client = Client::new(&helper);
    let mut mux = Mux::new(helper, Default::default(), client).unwrap();
    let mut out = Out::default();
    out.peer = Peer::Udp;
    mux.call(1, commands::MuxOpen::ID, &api::MuxOpenParams { features: None, object: 0, key: MuxKey::Backends }.encoded(), 0, &mut out);
    // Installed factories are published once their asynchronous version queries finish.
    let start = std::time::Instant::now();
    while !out.envelopes.iter().any(|e| matches!(e, Envelope::Notify(_))) {
        assert!(start.elapsed().as_secs() < 5, "the backend catalog was not published");
        mux.begin();
        mux.step(start.elapsed().as_millis() as u64, &[], &mut out).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let notifications: Vec<_> = out.envelopes.into_iter().filter_map(|e| match e { Envelope::Notify(n) => api::Notify::read(n.part, n.notify, &n.data), _ => None }).collect();
    assert!(!notifications.is_empty());
    assert!(notifications.iter().all(|n| !matches!(n, api::Notify::Mux(notify::Mux::Backends(_) | notify::Mux::Tree(_)))), "UDP mux values must go through recoverable state pieces");
}

/// A Herdr whose control ended (native.rs closes it on a step error; the helper goes on) does not withhold the backend
/// catalog: an open without a backend still gets mux.backends, so the app can open its pane (a recording of SSHSpaceTests
/// testConnectingSpinnerPrecedesAuthenticationAndClearsOnFailure: no catalog after "Herdr control ended", no pane, :106).
#[test]
fn an_ended_herdr_does_not_withhold_the_backend_catalog() {
    if isolation::isolated() { return; }
    let helper = Helper::fixture(false);
    let client = Client::new(&helper);
    let mut mux = Mux::new(helper, Default::default(), client).unwrap();
    mux.helper.native().borrow_mut().herdr.as_mut().expect("a local helper controls Herdr").close().unwrap();
    let mut out = Out::default();
    mux.call(1, commands::MuxOpen::ID, &api::MuxOpenParams { features: None, object: 0, key: MuxKey::Backends }.encoded(), 0, &mut out);
    let start = std::time::Instant::now();
    let published = |out: &Out| out.envelopes.iter().any(|e| matches!(e, Envelope::Notify(n)
        if matches!(api::Notify::read(n.part, n.notify, &n.data), Some(api::Notify::Mux(notify::Mux::Backends(_))))));
    while !published(&out) {
        assert!(start.elapsed().as_secs() < 5, "the backend catalog was not published");
        mux.begin();
        mux.step(start.elapsed().as_millis() as u64, &[], &mut out).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// Spec "Server over server": clients use one helper at once (two Mac tabs of one SSH session, a Mac and a phone): each has a
/// login of its own. A later client makes its own instead of taking the first one's, which stays the first one's (else
/// the Mac's second tab was refused "this mux request is outside the owned login" and the first lost its terminal).
#[test]
fn each_client_of_a_shared_helper_has_its_own_login() {
    if isolation::isolated() { return; }
    let helper = Helper::fixture(true);
    *helper.policy().borrow_mut() = Some(Default::default());
    let login = |mux: &mut Mux, call| {
        let mut out = Out::default();
        mux.call(call, commands::MuxCreate::ID, &api::MuxCreateParams { login: Some(true), ..Default::default() }.encoded(), 0, &mut out);
        match out.envelopes.into_iter().find_map(|e| match e { Envelope::Result(r) if r.call == call => Some(r.outcome), _ => None }) {
            Some(Outcome::Ok(bytes)) => commands::MuxCreate::read_result(&bytes).unwrap().pane,
            other => panic!("a login terminal: {other:?}"),
        }
    };
    let mut first = Mux::new(helper.clone(), Default::default(), Client::new(&helper)).unwrap();
    let one = login(&mut first, 1);
    let mut second = Mux::new(helper.clone(), Default::default(), Client::new(&helper)).unwrap();
    let two = login(&mut second, 2);
    let native = helper.native();
    let native = native.borrow();
    assert_eq!((first.client.terminal(&native), second.client.terminal(&native)), (Some(one), Some(two)));
}

/// Two clients on one helper: each owns the release (mux.close) of its own objects only.
#[test]
fn release_ownership_is_per_client_with_shared_helper() {
    if isolation::isolated() { return; }
    let helper = Helper::fixture(false);
    let mut first = Mux::new(helper.clone(), Default::default(), Client::new(&helper)).unwrap();
    let mut second = Mux::new(helper.clone(), Default::default(), Client::new(&helper)).unwrap();
    let mut out = Out::default();
    for (part, object) in [(&mut first, 1), (&mut second, 2)] {
        let params = api::MuxOpenParams { features: None, object, key: api::MuxKey::Backends }.encoded();
        part.call(object as u64, commands::MuxOpen::ID, &params, 0, &mut out);
        assert!(part.states.contains_key(&object));
    }
    let first_close = api::MuxCloseParams { object: 1 }.encoded();
    let second_close = api::MuxCloseParams { object: 2 }.encoded();
    assert!(first.owns_release(commands::MuxClose::ID, &first_close));
    assert!(!first.owns_release(commands::MuxClose::ID, &second_close));
    first.call(3, commands::MuxClose::ID, &first_close, 0, &mut out);
    assert!(!first.states.contains_key(&1));
    assert!(second.states.contains_key(&2));
    assert!(second.owns_release(commands::MuxClose::ID, &second_close));
}

/// Upstream aa2ec15 (notify.pace): a topology equal to the last one a subscription was sent is not sent again (tmux is
/// read again after every %window, %layout-change, %session notification, also when nothing the tree carries changed).
/// Ours skips it for every client, over the app/SSH link and over UDP (State::observe keeps the value it published);
/// a changed one goes.
#[test]
fn a_tree_read_again_unchanged_is_not_sent_again() {
    let tree = |name: &str| Value::Tree(api::MuxTree { sessions: vec![api::MuxSession { id: 6, name: name.into(), ..Default::default() }], ..Default::default() });
    for udp in [false, true] {
        let mut state = State::new(Some(5), 0);
        let mut out = Out::default();
        if udp { out.peer = Peer::Udp; }
        state.observe(5, tree("work"), false, false, 0, &mut out);
        assert!(!out.envelopes.is_empty(), "the first goes (udp {udp})");
        out.envelopes.clear();
        for now in 1..4 { state.observe(5, tree("work"), false, false, now, &mut out); }
        assert!(out.envelopes.is_empty(), "an equal tree read again goes no more (udp {udp})");
        state.observe(5, tree("build"), false, false, 4, &mut out);
        assert!(!out.envelopes.is_empty(), "a changed one goes (udp {udp})");
    }
}
