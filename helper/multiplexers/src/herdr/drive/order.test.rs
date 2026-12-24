use super::{Harness, sent};
use crate::{herdr::drive::Plan, json, testing::fixture};

/// The commands of one herdr server run in the order they were asked (upstream Herdr rpc.rs sends one request at a
/// time): a call waits behind every call submitted before it until that one ends, however it ends (here its connection
/// closes unanswered and the snapshot that confirms what happened comes), and behind none submitted after it. What reads
/// the server outside the queue (a close's inspection) asks this first, so a close asked after a move sees the move done.
#[test]
fn a_call_waits_behind_every_call_submitted_before_it() {
    let (mut host, initial) = Harness::new();
    let query = sent(&initial, "session.snapshot")[0].0;
    let snapshot = fixture("herdr-moves").into_iter().find(|r| r.0 && json::parse(&r.2).ok().is_some_and(|j| {
        j.root().get("result").and_then(|v| v.get("type")).and_then(|v| v.str()) == Some("session_snapshot")
    }) && String::from_utf8_lossy(&r.2).contains("terminal_id")).unwrap().2;
    host.line(query, &snapshot);
    host.finish(query);
    let pane = host.node("pane");
    for call in [5, 6] {
        host.driver.submit(call, Plan::Seek { pane, offset: call }, |r| r.map(|_| ()), &mut host.state);
    }
    let first = sent(&host.commit(), "pane.scroll")[0].0;
    let waiting = [4, 5, 6, 7].map(|call| host.driver.earlier(call));
    let confirm = sent(&host.finish(first), "session.snapshot")[0].0;
    host.line(confirm, &snapshot);
    host.finish(confirm);
    assert_eq!((waiting, [4, 5, 6, 7].map(|call| host.driver.earlier(call))), ([false, false, true, true], [false, false, false, true]));
}
