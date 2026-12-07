//! A pane moved out of its split into a workspace of its own goes back as upstream 2dc162c9 herdr actions.rs
//! Place::Extract/Place::Restore: the move keeps where it came from, and the restore rebuilds that tab in a new tab of
//! its workspace from the terminals' pane moves (the first alone, the other beside it at the recorded direction and
//! ratio). herdr-restore: upstream's recorded exchange of exactly that; rename.test.rs's harness.
use super::*;
use crate::{Axis, herdr::drive::Plan, json::Kind};

/// A JSON value as text with object keys sorted: the same request in another key order or spacing is the same.
fn canon(value: json::Value<'_>) -> String {
    let items = value.array().map(canon).collect::<Vec<_>>();
    match value.kind() {
        Kind::Object => {
            let mut pairs = items.chunks(2).map(|pair| format!("{}:{}", pair[0], pair[1])).collect::<Vec<_>>();
            pairs.sort();
            format!("{{{}}}", pairs.join(","))
        }
        Kind::Array => format!("[{}]", items.join(",")),
        Kind::String => format!("{:?}", value.str().unwrap()),
        Kind::Bool => value.bool().unwrap().to_string(),
        Kind::Null => "null".into(),
        Kind::Number => std::str::from_utf8(value.bytes().unwrap()).unwrap().into(),
    }
}
fn params(bytes: &[u8]) -> String { canon(json::parse(bytes).unwrap().root().get("params").unwrap()) }
/// A recorded reply answering the driver's own request id (upstream numbered its requests).
fn answering(reply: &[u8], request: &[u8]) -> Vec<u8> {
    let id = json::parse(request).unwrap().root().get("id").unwrap().str().unwrap().to_owned();
    let recorded = json::parse(reply).unwrap().root().get("id").unwrap().str().unwrap().to_owned();
    String::from_utf8(reply.to_vec()).unwrap().replacen(&format!(r#""id":"{recorded}""#), &format!(r#""id":"{id}""#), 1).into_bytes()
}

#[test]
fn an_extracted_pane_restores_its_original_split() {
    let records = fixture("herdr-restore").into_iter().map(|r| r.2).collect::<Vec<_>>();
    let (mut host, initial) = Harness::new();
    let query = sent(&initial, "session.snapshot")[0].0;
    host.line(query, &records[0]);
    host.finish(query);
    let (adapter, model) = (host.driver.adapter(), host.state.model());
    let pane = model.nodes().iter().find_map(|(id, node)| (matches!(node.body, Body::Pane(_)) && adapter.key(*id) == Some("term_65f07d1aeb0b81")).then_some(*id)).unwrap();
    let back = model.nodes().iter().find_map(|(id, node)| matches!(node.body, Body::Backend(_)).then_some(*id)).unwrap();
    let window = model.node(pane).unwrap().parent;
    let mut offered = Vec::new();
    let mut completed = Vec::new();
    host.driver.submit(1, Plan::Move { node: pane, parent: back, before: None, name: Some("Space A".into()), axis: Axis::Columns }, |r| r.map(|_| ()), &mut host.state);
    let mut step = host.commit();
    // Each recorded move: the request the driver sends, its reply, the snapshot that confirms it.
    for (call, at) in [(1, 1), (2, 4), (2, 7)] {
        if call == 2 && at == 4 {
            host.driver.submit(2, Plan::Restore(pane), |r| r.map(|_| ()), &mut host.state);
            step = host.commit();
            // The restore plans on a fresh snapshot, as upstream's.
            let fresh = sent(&step, "session.snapshot")[0].0;
            step = host.line(fresh, &records[3]);
            host.finish(fresh);
        }
        let (token, request) = sent(&step, "pane.move").remove(0);
        offered.push(params(&request));
        let reply = host.line(token, &answering(&records[at + 1], &request));
        host.finish(token);
        let confirmation = sent(&reply, "session.snapshot")[0].0;
        step = host.line(confirmation, &records[at + 2]);
        host.finish(confirmation);
        completed.extend(step.completed.iter().map(|c| (c.call, c.value.clone())));
    }
    // The restored tab is the original window again (its node), holding the pane.
    assert_eq!(
        (offered, completed, sent(&step, "pane.move").len(), host.state.model().node(pane).unwrap().parent),
        ([1, 4, 7].map(|at| params(&records[at])).to_vec(), vec![(1, Ok(())), (2, Ok(()))], 0, window)
    );
    host.close();
}
