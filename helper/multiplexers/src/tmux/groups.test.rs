use super::*;
use crate::testing::{backend, fixture};

#[test]
fn native_panes_keep_one_identity_when_windows_change() {
    let mut model = Model::new();
    let mut tmux = Tmux::new(false, backend(&mut model, "tmux"));
    let empty = model.clone();
    let mut seen = BTreeMap::<String, Vec<Id>>::new();
    for (received, _, line) in fixture("tmux-groups") {
        if received {
            tmux.receive(&mut model, Channel::Control, &line, &mut Vec::new())
                .unwrap();
            model.commit();
            for (key, id) in tmux.keys.ids().filter(|(key, _)| key.starts_with('%')) {
                let ids = seen.entry(key.to_owned()).or_default();
                if ids.last() != Some(&id) {
                    ids.push(id);
                }
            }
        } else {
            tmux.sent(Channel::Control, &line);
        }
    }
    let expected: BTreeMap<_, _> = seen
        .iter()
        .map(|(key, ids)| (key.clone(), vec![ids[0]]))
        .collect();
    assert_eq!(
        seen.keys().map(String::as_str).collect::<Vec<_>>(),
        vec!["%0", "%1", "%2", "%3"]
    );
    assert_eq!(seen, expected);
    let nodes = |model: &Model| {
        model
            .nodes()
            .iter()
            .map(|(id, node)| (*id, node.parent, node.key.clone(), node.body.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(nodes(&model), nodes(&empty));
}

/// Spaces (window groups) follow the order tmux made their windows, as upstream publishes them, not their random keys:
/// in an iOS run the second space made, group DF71C892-…, came before the first, E726179D-…, and
/// TabsWorkspaceTests testRealTmuxTopologyMapsSessionsWindowsAndPanes saw them swapped.
#[test]
fn window_groups_follow_their_windows_creation_not_their_keys() {
    let mut model = Model::new();
    let backend = backend(&mut model, "tmux");
    let mut tmux = Tmux::new(false, backend);
    tmux.session(&mut model, "$1", "fixture".into());
    let affinity = |group: &str| crate::tmux::affinity::Affinity {
        group: group.into(), name: "usr".into(), order: 0, directory: None, creation: None,
    };
    // @9 first, @10 second (numerically, not as text); the first one's group key sorts after the second one's.
    for (window, group) in [("@9", "E726179D-F39C-48FB-95B0-0480A7589F90"), ("@10", "DF71C892-D259-418E-8192-F88F7F5BEFA8")] {
        let id = tmux.window(&mut model, window).unwrap();
        tmux.groups.windows.insert(id, affinity(group));
    }
    tmux.group(&mut model);
    model.commit();
    let Some(Body::Backend(published)) = model.node(backend).map(|node| node.body.clone()) else { panic!("backend") };
    let first = |session: Id| match model.node(session).map(|node| &node.body) {
        Some(Body::Session(session)) => session.windows.iter().map(|id| tmux.keys.key(*id).unwrap().to_owned()).collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    assert_eq!(published.sessions.iter().map(|id| first(*id)).collect::<Vec<_>>(), vec![vec!["@9".to_owned()], vec!["@10".to_owned()]]);
}
