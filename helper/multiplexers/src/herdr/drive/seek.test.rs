use super::{Harness, sent};
use crate::{
    control::{Completion, Failure},
    herdr::drive::Plan,
    json,
    testing::fixture,
};

/// A scrollbar drag on a herdr pane puts herdr's history at that place by the pane's herdr id (upstream
/// `pane.scroll` with `offset_from_bottom`); a node that is not a pane fails without touching herdr.
#[test]
fn a_seek_scrolls_the_herdr_pane_to_its_offset() {
    let (mut host, initial) = Harness::new();
    let query = sent(&initial, "session.snapshot")[0].0;
    let snapshot = fixture("herdr-moves").into_iter().find(|r| r.0 && json::parse(&r.2).ok().is_some_and(|j| {
        j.root().get("result").and_then(|v| v.get("type")).and_then(|v| v.str()) == Some("session_snapshot")
    }) && String::from_utf8_lossy(&r.2).contains("terminal_id")).unwrap().2;
    host.line(query, &snapshot);
    host.finish(query);
    let (tab, pane) = (host.node("tab"), host.node("pane"));
    let name = host.driver.adapter().name(pane).unwrap().to_owned();
    let mut requests = Vec::new();
    for (call, node, offset) in [(5, tab, 3), (6, pane, 42)] {
        host.driver.submit(call, Plan::Seek { pane: node, offset }, |r| r.map(|_| ()), &mut host.state);
        let step = host.commit();
        requests.push((step.completed.clone(), sent(&step, "pane.scroll").into_iter().map(|(_, b)| String::from_utf8(b).unwrap()).collect::<Vec<_>>()));
    }
    assert_eq!(requests, vec![
        (vec![Completion { call: 5, version: host.state.model().version(), value: Err(Failure { code: "expired".into(), message: "This Herdr terminal is no longer available.".into() }) }], vec![]),
        (vec![], vec![format!(r#"{{"id":"command:6","method":"pane.scroll","params":{{"pane_id":"{name}","offset_from_bottom":42}}}}"#)]),
    ]);
}
