use super::{Harness, sent};
use crate::{
    control::{Completion, Failure},
    herdr::drive::Plan,
    json,
    testing::fixture,
};

/// A divider drag on a herdr tab sets that split's ratio by its herdr path (upstream `layout.set_split_ratio`),
/// clamped as upstream did; a divider the tab does not have fails without touching herdr.
#[test]
fn a_divider_ratio_sets_the_herdr_split_at_its_path() {
    let (mut host, initial) = Harness::new();
    let query = sent(&initial, "session.snapshot")[0].0;
    let split = fixture("herdr-moves").into_iter().find(|r| r.0 && json::parse(&r.2).ok().is_some_and(|j| {
        j.root().get("result").and_then(|v| v.get("type")).and_then(|v| v.str()) == Some("session_snapshot")
    }) && String::from_utf8_lossy(&r.2).contains("split_0_root")).unwrap().2;
    host.line(query, &split);
    host.finish(query);
    let tab = host.node("tab");
    let mut requests = Vec::new();
    for (call, divider, ratio) in [(5, 1, 0.5), (6, 0, 0.95)] {
        host.driver.submit(call, Plan::Ratio { window: tab, divider, ratio }, |r| r.map(|_| ()), &mut host.state);
        let step = host.commit();
        requests.push((step.completed.clone(), sent(&step, "layout.set_split_ratio").into_iter().map(|(_, b)| String::from_utf8(b).unwrap()).collect::<Vec<_>>()));
    }
    assert_eq!(requests, vec![
        (vec![Completion { call: 5, version: host.state.model().version(), value: Err(Failure { code: "expired".into(), message: "This Herdr divider is no longer available.".into() }) }], vec![]),
        (vec![], vec![r#"{"id":"command:6","method":"layout.set_split_ratio","params":{"tab_id":"w1:t1","path":[],"ratio":0.9}}"#.to_owned()]),
    ]);
}
