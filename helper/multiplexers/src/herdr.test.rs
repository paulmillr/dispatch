use super::*;
use crate::model::Event;
use crate::testing::{History, Random, backend, fixture};
use crate::{Agent, Axis, Body, State, json, simd};

/// herdr-moves played into an observing adapter, one commit per line: the history, and the state after every
/// snapshot that changed something.
fn play() -> (History, Vec<String>, Model, Herdr) {
    let mut model = Model::new();
    let mut herdr = Herdr::new(false, backend(&mut model, "herdr"));
    let mut history = History::default();
    history.record(&model);
    let mut states = Vec::new();
    let mut out = Vec::new();
    for (received, channel, line) in fixture("herdr-moves") {
        let channel = match channel.strip_prefix("pane:") {
            Some(key) => match herdr.id(key) {
                Some(id) => Channel::Pane(id),
                None => continue,
            },
            None => Channel::Control,
        };
        if !received {
            herdr.sent(channel, &line);
            continue;
        }
        herdr.receive(&mut model, channel, &line, &mut out).unwrap();
        let before = model.version();
        model.commit();
        history.record(&model);
        if model.version() != before && line.windows(16).any(|w| w == b"session_snapshot") {
            states.push(model.to_string());
        }
    }
    assert_eq!(out, vec![]);
    (history, states, model, herdr)
}

/// Each snapshot that changed something, as the model shows it: creation, splits, panes moved across tabs and
/// workspaces (same terminal, same node), a workspace emptied away, a tab reordered, zoom.
#[test]
fn recorded_moves_keep_their_terminals() {
    let (_, states, _, _) = play();
    let expected: Vec<&str> = vec![
        r#"0@3 "" root active=1 [1]
  1@3 "herdr:host" backend "herdr" "herdr" active=4 [4]
    4@3 "w1" session "home" active=3 [3]
      3@3 "w1:t1" window "1" active=2 - 120x40+0+0:2
        2@3 "term_65e1d43648eb41" pane "" 120x40 - command="" directory="/private/tmp/dt-journal/home"
"#,
        r#"0@5 "" root active=1 [1]
  1@5 "herdr:host" backend "herdr" "herdr" active=4 [4]
    4@5 "w1" session "home" active=3 [3]
      3@5 "w1:t1" window "1" active=5 - 120x40+0+0(36x40+0+0:2 | 84x40+36+0:5)
        2@4 "term_65e1d43648eb41" pane "" 146x44 a command="" directory="/private/tmp/dt-journal/home"
        5@5 "term_65e1d4369001c2" pane "" 84x40 - command="" directory="/private/tmp/dt-journal/home"
"#,
        r#"0@7 "" root active=1 [1]
  1@7 "herdr:host" backend "herdr" "herdr" active=4 [4]
    4@7 "w1" session "home" active=7 [3, 7]
      3@6 "w1:t1" window "1" active=5 - 120x40+0+0(36x40+0+0:2 | 84x40+36+0:5)
        2@6 "term_65e1d43648eb41" pane "" 42x42 a command="" directory="/private/tmp/dt-journal/home"
        5@5 "term_65e1d4369001c2" pane "" 84x40 - command="" directory="/private/tmp/dt-journal/home"
      7@7 "w1:t2" window "2" active=6 - 120x40+0+0:6
        6@7 "term_65e1d436ba3ba3" pane "" 120x40 - command="" directory="/private/tmp/dt-journal/home"
"#,
        r#"0@9 "" root active=1 [1]
  1@9 "herdr:host" backend "herdr" "herdr" active=4 [4, 9]
    4@9 "w1" session "home" active=7 [3, 7]
      3@9 "w1:t1" window "1" active=5 - 120x40+0+0:5
        5@8 "term_65e1d4369001c2" pane "" 101x42 a command="" directory="/private/tmp/dt-journal/home"
      7@7 "w1:t2" window "2" active=6 - 120x40+0+0:6
        6@7 "term_65e1d436ba3ba3" pane "" 120x40 - command="" directory="/private/tmp/dt-journal/home"
    9@9 "w2" session "Space A" active=8 [8]
      8@9 "w2:t1" window "1" active=2 - 120x40+0+0:2
        2@6 "term_65e1d43648eb41" pane "" 42x42 a command="" directory="/private/tmp/dt-journal/home"
"#,
        r#"0@10 "" root active=1 [1]
  1@10 "herdr:host" backend "herdr" "herdr" active=4 [4, 9]
    4@10 "w1" session "home" active=7 [7]
      7@10 "w1:t2" window "1" active=6 - 120x40+0+0:6
        6@7 "term_65e1d436ba3ba3" pane "" 120x40 - command="" directory="/private/tmp/dt-journal/home"
    9@10 "w2" session "Space A" active=8 [8]
      8@10 "w2:t1" window "1" active=2 - 120x40+0+0(36x40+0+0:2 | 84x40+36+0:5)
        2@6 "term_65e1d43648eb41" pane "" 42x42 a command="" directory="/private/tmp/dt-journal/home"
        5@8 "term_65e1d4369001c2" pane "" 101x42 a command="" directory="/private/tmp/dt-journal/home"
"#,
        r#"0@11 "" root active=1 [1]
  1@11 "herdr:host" backend "herdr" "herdr" active=9 [4, 9]
    4@10 "w1" session "home" active=7 [7]
      7@10 "w1:t2" window "1" active=6 - 120x40+0+0:6
        6@7 "term_65e1d436ba3ba3" pane "" 120x40 - command="" directory="/private/tmp/dt-journal/home"
    9@11 "w2" session "Space A" active=8 [8]
      8@11 "w2:t1" window "1" active=5 - 120x40+0+0(36x40+0+0:2 | 84x40+36+0:5)
        2@6 "term_65e1d43648eb41" pane "" 42x42 a command="" directory="/private/tmp/dt-journal/home"
        5@8 "term_65e1d4369001c2" pane "" 101x42 a command="" directory="/private/tmp/dt-journal/home"
"#,
        r#"0@12 "" root active=1 [1]
  1@12 "herdr:host" backend "herdr" "herdr" active=4 [4, 9]
    4@10 "w1" session "home" active=7 [7]
      7@10 "w1:t2" window "1" active=6 - 120x40+0+0:6
        6@7 "term_65e1d436ba3ba3" pane "" 120x40 - command="" directory="/private/tmp/dt-journal/home"
    9@11 "w2" session "Space A" active=8 [8]
      8@11 "w2:t1" window "1" active=5 - 120x40+0+0(36x40+0+0:2 | 84x40+36+0:5)
        2@6 "term_65e1d43648eb41" pane "" 42x42 a command="" directory="/private/tmp/dt-journal/home"
        5@8 "term_65e1d4369001c2" pane "" 101x42 a command="" directory="/private/tmp/dt-journal/home"
"#,
        r#"0@13 "" root active=1 [1]
  1@13 "herdr:host" backend "herdr" "herdr" active=9 [4, 9]
    4@10 "w1" session "home" active=7 [7]
      7@10 "w1:t2" window "1" active=6 - 120x40+0+0:6
        6@7 "term_65e1d436ba3ba3" pane "" 120x40 - command="" directory="/private/tmp/dt-journal/home"
    9@11 "w2" session "Space A" active=8 [8]
      8@11 "w2:t1" window "1" active=5 - 120x40+0+0(36x40+0+0:2 | 84x40+36+0:5)
        2@6 "term_65e1d43648eb41" pane "" 42x42 a command="" directory="/private/tmp/dt-journal/home"
        5@8 "term_65e1d4369001c2" pane "" 101x42 a command="" directory="/private/tmp/dt-journal/home"
"#,
        r#"0@17 "" root active=1 [1]
  1@17 "herdr:host" backend "herdr" "herdr" active=9 [4, 9]
    4@14 "w1" session "home" active=7 [7]
      7@14 "w1:t2" window "1" active=6 - 120x40+0+0:6
        6@14 "term_65e1d436ba3ba3" pane "" 146x44 a command="" directory="/private/tmp/dt-journal/home"
    9@17 "w2" session "Space A" active=8 [8]
      8@17 "w2:t1" window "1" active=2 zoomed - 120x40+0+0(36x40+0+0:2 | 84x40+36+0:5)
        2@15 "term_65e1d43648eb41" pane "" 31x42 a command="" directory="/private/tmp/dt-journal/home"
        5@16 "term_65e1d4369001c2" pane "" 77x42 a command="" directory="/private/tmp/dt-journal/home"
"#,
        r#"0@19 "" root active=1 [1]
  1@19 "herdr:host" backend "herdr" "herdr" active=9 [4, 9]
    4@14 "w1" session "home" active=7 [7]
      7@14 "w1:t2" window "1" active=6 - 120x40+0+0:6
        6@14 "term_65e1d436ba3ba3" pane "" 146x44 a command="" directory="/private/tmp/dt-journal/home"
    9@19 "w2" session "Space A" active=8 [8]
      8@19 "w2:t1" window "1" active=2 - 120x40+0+0(36x40+0+0:2 | 84x40+36+0:5)
        2@18 "term_65e1d43648eb41" pane "" 111x42 a command="" directory="/private/tmp/dt-journal/home"
        5@16 "term_65e1d4369001c2" pane "" 77x42 a command="" directory="/private/tmp/dt-journal/home"
"#,
        r#"0@20 "" root active=1 [1]
  1@20 "herdr:host" backend "herdr" "herdr" active=9 [4, 9]
    4@20 "w1" session "home" active=7 [7, 10]
      7@14 "w1:t2" window "1" active=6 - 120x40+0+0:6
        6@14 "term_65e1d436ba3ba3" pane "" 146x44 a command="" directory="/private/tmp/dt-journal/home"
      10@20 "w1:t3" window "1" renamed active=2 - 120x40+0+0:2
        2@18 "term_65e1d43648eb41" pane "" 111x42 a command="" directory="/private/tmp/dt-journal/home"
    9@20 "w2" session "Space A" active=8 [8]
      8@20 "w2:t1" window "1" active=5 - 120x40+0+0:5
        5@16 "term_65e1d4369001c2" pane "" 77x42 a command="" directory="/private/tmp/dt-journal/home"
"#,
        r#"0@21 "" root active=1 [1]
  1@21 "herdr:host" backend "herdr" "herdr" active=4 [4]
    4@21 "w1" session "home" active=7 [7, 10]
      7@14 "w1:t2" window "1" active=6 - 120x40+0+0:6
        6@14 "term_65e1d436ba3ba3" pane "" 146x44 a command="" directory="/private/tmp/dt-journal/home"
      10@21 "w1:t3" window "1" renamed active=2 - 120x40+0+0(36x40+0+0:2 | 84x40+36+0:5)
        2@18 "term_65e1d43648eb41" pane "" 111x42 a command="" directory="/private/tmp/dt-journal/home"
        5@16 "term_65e1d4369001c2" pane "" 77x42 a command="" directory="/private/tmp/dt-journal/home"
"#,
        r#"0@22 "" root active=1 [1]
  1@22 "herdr:host" backend "herdr" "herdr" active=4 [4]
    4@22 "w1" session "home" active=7 [10, 7]
      10@22 "w1:t3" window "1" active=2 - 120x40+0+0(36x40+0+0:2 | 84x40+36+0:5)
        2@18 "term_65e1d43648eb41" pane "" 111x42 a command="" directory="/private/tmp/dt-journal/home"
        5@16 "term_65e1d4369001c2" pane "" 77x42 a command="" directory="/private/tmp/dt-journal/home"
      7@22 "w1:t2" window "2" active=6 - 120x40+0+0:6
        6@14 "term_65e1d436ba3ba3" pane "" 146x44 a command="" directory="/private/tmp/dt-journal/home"
"#,
        r#"0@23 "" root active=1 [1]
  1@23 "herdr:host" backend "herdr" "herdr" active=4 [4]
    4@23 "w1" session "home" active=10 [10, 7]
      10@23 "w1:t3" window "1" active=2 zoomed - 120x40+0+0(36x40+0+0:2 | 84x40+36+0:5)
        2@18 "term_65e1d43648eb41" pane "" 111x42 a command="" directory="/private/tmp/dt-journal/home"
        5@16 "term_65e1d4369001c2" pane "" 77x42 a command="" directory="/private/tmp/dt-journal/home"
      7@22 "w1:t2" window "2" active=6 - 120x40+0+0:6
        6@14 "term_65e1d436ba3ba3" pane "" 146x44 a command="" directory="/private/tmp/dt-journal/home"
"#,
    ];
    assert_eq!(states, expected);
}

#[test]
fn recorded_history_survives_any_delivery() {
    let (history, _, model, _) = play();
    history.in_order();
    for round in 0..8 {
        history.deliver(&mut Random::new(round), &model);
    }
}

/// A coding agent's states as herdr reported them (unknown, blocked on a question, idle, working, ...): the pane
/// carries each, typed, and the hint follows. herdr names the agent and its state; nothing else (no blocked kind,
/// progress or message) in the recordings.
#[test]
fn agent_states_as_herdr_reports_them() {
    let mut model = Model::new();
    let mut herdr = Herdr::new(false, backend(&mut model, "herdr"));
    let mut out = Vec::new();
    let mut seen: Vec<(Option<Agent>, Option<State>)> = Vec::new();
    for (received, channel, line) in fixture("herdr-agents") {
        if channel != "control" {
            continue;
        }
        if !received {
            herdr.sent(Channel::Control, &line);
            continue;
        }
        herdr
            .receive(&mut model, Channel::Control, &line, &mut out)
            .unwrap();
        model.commit();
        let Some(pane) = herdr.id("term_65e1d5f616b3d1") else {
            continue;
        };
        let Some(Body::Pane(body)) = model.node(pane).map(|node| node.body.clone()) else {
            panic!()
        };
        let now = (body.agent, model.hint(pane).unwrap().agent);
        if seen.last() != Some(&now) {
            seen.push(now);
        }
    }
    let claude = |state| Agent {
        state,
        app: "claude".into(),
        ..Agent::default()
    };
    let expected: Vec<(Option<Agent>, Option<State>)> = [
        State::Unknown,
        State::Blocked,
        State::Idle,
        State::Working,
        State::Idle,
        State::Working,
    ]
    .map(|state| (Some(claude(state)), Some(state)))
    .to_vec();
    assert_eq!(seen, expected);
    assert_eq!(out, vec![]);
}

/// Recorded frames of one terminal: each decodes to its bytes, in sequence; a new size is a resize.
#[test]
fn frames_become_output_and_sizes() {
    let records = fixture("herdr-frames");
    let mut model = Model::new();
    let mut herdr = Herdr::new(false, backend(&mut model, "herdr"));
    let key = records[0].1.strip_prefix("pane:").unwrap().to_owned();
    let pane = herdr.keys.node(&mut model, &key, || {
        (key.clone(), Body::Pane(Default::default()))
    });
    let mut out = Vec::new();
    let (mut expected, mut seq, mut size) = (Vec::new(), 0, [0, 0]);
    for (received, channel, line) in &records {
        assert_eq!(channel.strip_prefix("pane:"), Some(key.as_str()));
        if !received {
            continue;
        }
        herdr
            .receive(&mut model, Channel::Pane(pane), line, &mut out)
            .unwrap();
        let json = json::parse(line).unwrap();
        let frame = json.root();
        let number = frame.get("seq").unwrap().u64().unwrap();
        let frame_size =
            [frame.get("width"), frame.get("height")].map(|v| v.unwrap().u64().unwrap() as u16);
        if number > seq && frame_size != size {
            size = frame_size;
            expected.push(Event::Resized(pane, size[0], size[1]));
        }
        if number > seq {
            let mut bytes = Vec::new();
            simd::plain::base64(frame.get("bytes").unwrap().bytes().unwrap(), &mut bytes).unwrap();
            expected.push(Event::Output(pane, bytes));
            seq = number;
        }
    }
    let events: Vec<Event> = model
        .events()
        .into_iter()
        .filter(|e| !matches!(e, Event::Output(_, b) if b.is_empty()))
        .collect();
    let resizes = |events: &[Event]| {
        events
            .iter()
            .filter(|e| matches!(e, Event::Resized(..)))
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(resizes(&events), resizes(&expected));
    let joined = |events: &[Event]| -> Vec<u8> {
        events
            .iter()
            .flat_map(|e| {
                if let Event::Output(_, bytes) = e {
                    bytes.clone()
                } else {
                    Vec::new()
                }
            })
            .collect()
    };
    assert_eq!(joined(&events), joined(&expected));
    assert_eq!(out, vec![]);
}

/// A driving adapter subscribes and asks for the session; events while a snapshot is on its way ask once more.
#[test]
fn driving_subscribes_and_asks_for_snapshots() {
    let mut model = Model::new();
    let mut herdr = Herdr::new(true, backend(&mut model, "herdr"));
    let mut out = Vec::new();
    herdr.start(&mut model, &mut out);
    let events: Vec<Vec<u8>> = fixture("herdr-moves")
        .into_iter()
        .filter(|r| r.0 && r.2.starts_with(br#"{"data""#))
        .map(|r| r.2)
        .collect();
    for event in &events[..3] {
        herdr
            .receive(&mut model, Channel::Control, event, &mut out)
            .unwrap();
    }
    let lines: Vec<String> = out
        .iter()
        .map(|o| match o {
            Out::Write(Channel::Control, line) => String::from_utf8(line.clone()).unwrap(),
            other => panic!("{other:?}"),
        })
        .collect();
    let subscribe = [
        "workspace.created",
        "workspace.updated",
        "workspace.metadata_updated",
        "workspace.renamed",
        "workspace.closed",
        "workspace.moved",
        "workspace.reordered",
        "workspace.focused",
        "tab.created",
        "tab.renamed",
        "tab.closed",
        "tab.moved",
        "tab.focused",
        "pane.created",
        "pane.closed",
        "pane.moved",
        "pane.focused",
        "pane.updated",
        "pane.exited",
        "pane.agent_detected",
        "layout.updated",
    ]
    .map(|name| format!(r#"{{"type":"{name}"}}"#))
    .join(",");
    let expected = [
        format!(
            r#"{{"id":"1","method":"events.subscribe","params":{{"subscriptions":[{subscribe}]}}}}"#
        ),
        r#"{"id":"2","method":"session.snapshot","params":{}}"#.to_owned(),
    ];
    assert_eq!(lines, expected);
}

/// Each command as herdr requests (or pane stream lines), on the state the recording left.
#[test]
fn commands_become_herdr_requests() {
    let (_, _, mut model, mut herdr) = play();
    let (workspace, tab, pane) = (
        herdr.id("w1").unwrap(),
        herdr.id("w1:t2").unwrap(),
        herdr.id("term_65e1d436ba3ba3").unwrap(),
    );
    let commands = [
        Command::Create {
            parent: model.node(workspace).unwrap().parent.unwrap(),
        },
        Command::Create { parent: workspace },
        Command::Split {
            pane,
            axis: Axis::Rows,
        },
        Command::Focus(pane),
        Command::Focus(tab),
        Command::Focus(workspace),
        Command::Rename {
            id: workspace,
            name: "a \"b\"",
        },
        Command::Rename { id: tab, name: "t" },
        Command::Rename {
            id: pane,
            name: "p",
        },
        // The recorded client had attached the pane; once detached, typing and sizing need a new attach.
        Command::Detach(pane),
        Command::Input { pane, bytes: b"" },
        Command::Resize {
            id: pane,
            cols: 80,
            rows: 24,
        },
        // At the recorded first full frame's size: a pane takes input once that frame arrived (778fa3f7).
        Command::Attach {
            pane,
            cols: 146,
            rows: 44,
        },
        Command::Input {
            pane,
            bytes: &[0x1b, b'[', b'A'],
        },
        Command::Resize {
            id: pane,
            cols: 100,
            rows: 30,
        },
        Command::Resize {
            id: tab,
            cols: 100,
            rows: 30,
        },
        Command::Close(pane),
        Command::Close(tab),
        Command::Close(workspace),
    ];
    let frame = fixture("herdr-moves")
        .into_iter()
        .find(|(received, channel, line)| *received && channel == "pane:term_65e1d436ba3ba3" && String::from_utf8_lossy(line).contains("\"terminal.frame\""))
        .unwrap()
        .2;
    let results: Vec<String> = commands
        .iter()
        .map(|command| {
            let mut out = Vec::new();
            let result = herdr.command(&mut model, *command, &mut out);
            if matches!(command, Command::Attach { .. }) {
                let mut framed = Vec::new();
                herdr.receive(&mut model, Channel::Pane(pane), &frame, &mut framed).unwrap();
                assert_eq!(framed, vec![]);
            }
            let lines: Vec<String> = out
                .iter()
                .map(|o| match o {
                    Out::Write(channel, line) => {
                        format!("{channel:?} {}", String::from_utf8_lossy(line))
                    }
                    other => format!("{other:?}"),
                })
                .collect();
            format!("{result:?} {}", lines.join(" / "))
        })
        .collect();
    let expected = [
        r#"Ok(()) Control {"id":"1","method":"workspace.create","params":{}}"#,
        r#"Ok(()) Control {"id":"2","method":"tab.create","params":{"workspace_id":"w1"}}"#,
        r#"Ok(()) Control {"id":"3","method":"pane.split","params":{"target_pane_id":"w1:p3","direction":"down"}}"#,
        r#"Ok(()) Control {"id":"4","method":"pane.focus","params":{"pane_id":"w1:p3"}}"#,
        r#"Ok(()) Control {"id":"5","method":"tab.focus","params":{"tab_id":"w1:t2"}}"#,
        r#"Ok(()) Control {"id":"6","method":"workspace.focus","params":{"workspace_id":"w1"}}"#,
        r#"Ok(()) Control {"id":"7","method":"workspace.rename","params":{"workspace_id":"w1","label":"a \"b\""}}"#,
        r#"Ok(()) Control {"id":"8","method":"tab.rename","params":{"tab_id":"w1:t2","label":"t"}}"#,
        r#"Ok(()) Control {"id":"9","method":"pane.rename","params":{"pane_id":"w1:p3","label":"p"}}"#,
        "Ok(()) Close(6)",
        "Err(Unknown) ",
        "Err(Unknown) ",
        r#"Ok(()) Open { pane: 6, target: "term_65e1d436ba3ba3", cols: 146, rows: 44 }"#,
        r#"Ok(()) Pane(6) {"type":"terminal.input","bytes":"G1tB"}"#,
        r#"Ok(()) Pane(6) {"type":"terminal.resize","cols":100,"rows":30}"#,
        "Err(Unsupported) ",
        r#"Ok(()) Control {"id":"10","method":"pane.close","params":{"pane_id":"w1:p3"}}"#,
        r#"Ok(()) Control {"id":"11","method":"tab.close","params":{"tab_id":"w1:t2"}}"#,
        r#"Ok(()) Control {"id":"12","method":"workspace.close","params":{"workspace_id":"w1"}}"#,
    ];
    assert_eq!(results, expected);
}

/// What the recorded helper reported to the app at each point, against the model fed the same lines. One known
/// difference: the helper reports the size it asked herdr to draw at as soon as it asks; the model reports the size
/// herdr draws at (its frames). Here the frame at 31x42 arrives after the helper's next report.
#[test]
fn matches_what_the_helper_reported() {
    let (compared, skipped, failures) =
        crate::testing::compare("herdr-moves", &|k| Box::new(Herdr::new(false, k)), true);
    assert_eq!(
        crate::testing::compare("herdr-agents", &|k| Box::new(Herdr::new(false, k)), true),
        (2, 0, vec![])
    );
    let terminal = |size| {
        format!(
            r#"terminal term_65e1d43648eb41 "" cwd=Some("/private/tmp/dt-journal/home") size=Some({size})"#
        )
    };
    let requested = (vec![terminal("(31, 42)")], vec![terminal("(42, 42)")]);
    assert_eq!((compared, skipped, failures), (11, 0, vec![requested]));
}

/// Detach is local ownership: the recorded server tree stays intact and all descendants carry the retained flag.
#[test]
fn detach_retains_recorded_server_tree_and_reveals_its_ancestry() {
    let (_, _, mut model, mut adapter) = play();
    let nodes = |model: &Model| model.nodes().iter().map(|(&id, node)| { let mut node = node.clone(); node.version = 0; (id, node) }).collect::<std::collections::BTreeMap<_, _>>();
    let before = nodes(&model);
    let backend = adapter.backend;
    let pane = before.iter().find_map(|(&id, node)| matches!(node.body, Body::Pane(_)).then_some(id)).unwrap();
    adapter.detach(&mut model, backend, true).unwrap();
    let mut expected = before.clone();
    for node in expected.values_mut() {
        match &mut node.body {
            Body::Session(value) => value.detached = true,
            Body::Window(value) => value.detached = true,
            Body::Pane(value) => value.detached = true,
            _ => {},
        }
    }
    assert_eq!(nodes(&model), expected);
    // A repeated real observer snapshot must not turn retained work back into an attached view.
    let snapshot = fixture("herdr-moves").into_iter().filter(|(received, channel, line)| *received && channel == "control" && line.windows(16).any(|s| s == b"session_snapshot")).last().unwrap().2;
    adapter.receive(&mut model, Channel::Control, &snapshot, &mut Vec::new()).unwrap();
    assert_eq!(nodes(&model), expected);
    adapter.detach(&mut model, pane, false).unwrap();
    assert_eq!(nodes(&model), before);
}

/// A scroll is herdr's own terminal.scroll line on the attached pane's stream (herdr decides: its history, a mouse
/// report or cursor keys); without that stream there is nothing to scroll.
#[test]
fn scrolls_go_to_the_attached_terminal() {
    let (_, _, mut model, mut herdr) = play();
    let pane = herdr.id("term_65e1d436ba3ba3").unwrap();
    let scroll = |lines, page| Command::Scroll { pane, scroll: crate::Scroll { lines, page, column: 4, row: 5, modifiers: 1 } };
    let results: Vec<String> = [scroll(3, false), scroll(-24, true), Command::Detach(pane), scroll(3, false)]
        .into_iter()
        .map(|command| {
            let mut out = Vec::new();
            let result = herdr.command(&mut model, command, &mut out);
            let lines: Vec<String> = out.iter().map(|o| match o {
                Out::Write(channel, line) => format!("{channel:?} {}", String::from_utf8_lossy(line)),
                other => format!("{other:?}"),
            }).collect();
            format!("{result:?} {}", lines.join(" / "))
        })
        .collect();
    let expected = [
        r#"Ok(()) Pane(6) {"type":"terminal.scroll","direction":"up","lines":3,"source":"wheel","column":4,"row":5,"modifiers":1}"#,
        r#"Ok(()) Pane(6) {"type":"terminal.scroll","direction":"down","lines":24,"source":"page_key","column":4,"row":5,"modifiers":1}"#,
        "Ok(()) Close(6)",
        "Err(Unknown) ",
    ];
    assert_eq!(results, expected);
}

/// A pane's history is herdr's (it renders the pane): each snapshot's `scroll` of the pane (rows back from the bottom,
/// of how many) is its history, and the subscription asks herdr to say when that changes. The recording's panes sit
/// at the bottom; the same snapshot with its numbers moved shows they are carried as said.
#[test]
fn panes_keep_herdr_s_history_position() {
    let snapshot = fixture("herdr-moves").into_iter().filter(|(received, channel, line)| *received && channel == "control" && line.windows(16).any(|s| s == b"session_snapshot")).last().unwrap().2;
    let moved = String::from_utf8(snapshot.clone()).unwrap().replacen(r#""offset_from_bottom":0,"max_offset_from_bottom":0"#, r#""offset_from_bottom":7,"max_offset_from_bottom":300"#, 1);
    for line in [snapshot, moved.into_bytes()] {
        let mut model = Model::new();
        let mut herdr = Herdr::new(true, backend(&mut model, "herdr"));
        let mut out = Vec::new();
        herdr.receive(&mut model, Channel::Control, &line, &mut out).unwrap();
        let data = json::parse(&line).unwrap();
        let panes = data.root().get("result").and_then(|r| r.get("snapshot")).and_then(|s| s.get("panes")).unwrap().array();
        let (mut said, mut kept, mut watched) = (Vec::new(), Vec::new(), BTreeMap::new());
        for pane in panes {
            let id = herdr.id(pane.get("terminal_id").unwrap().str().unwrap()).unwrap();
            let number = |key| pane.get("scroll").and_then(|s| s.get(key)).and_then(Value::u64).unwrap();
            said.push((id, Some(crate::History { offset: number("offset_from_bottom"), max: number("max_offset_from_bottom") })));
            kept.push((id, herdr.history(id)));
            let name = quote(pane.get("pane_id").unwrap().str().unwrap());
            watched.insert(name.clone(), ["agent_status_changed", "scroll_changed"].map(|kind| format!(r#"{{"type":"pane.{kind}","pane_id":{name}}}"#)).join(","));
        }
        assert_eq!(kept, said);
        let items: Vec<String> = EVENTS.iter().map(|name| format!(r#"{{"type":"{name}"}}"#)).chain(watched.into_values()).collect();
        let subscribe = format!(r#"{{"id":"1","method":"events.subscribe","params":{{"subscriptions":[{}]}}}}"#, items.join(","));
        assert_eq!(out, vec![Out::Write(Channel::Control, subscribe.into_bytes())]);
    }
}

/// herdr ends an attach saying why (terminal.closed). Its program exited, or the terminal is gone: the terminal ended,
/// and a pane does not attach to it again; any other reason (a detach, another client) ends only the attach, as upstream
/// 2dc162c9 native.rs Decoder::frame ("closed"). The lines as herdr sent them in
/// IntegrationPreferencesTests/testHerdrToggleRetainedLauncherEOFDetachAndClose (reactor-37319-0.rpl.zst, sha256
/// c06ddb93eb499b4aa9bc9409e5aa7d49e07224aaaff5b81e71fe892e97635a8d: native/herdr/control/{9,11,6} child io).
#[test]
fn a_terminal_herdr_closed_ended_only_when_it_exited_or_is_gone() {
    let lines = [
        r#"{"reason":"terminal term_65f194fee97b02 exited","type":"terminal.closed"}"#,
        r#"{"reason":"terminal attach ended: terminal term_65f194ff74e6a3 not found","type":"terminal.closed"}"#,
        r#"{"reason":"detached","type":"terminal.closed"}"#,
    ];
    let ended: Vec<bool> = lines.iter().map(|line| {
        let (_, _, mut model, mut herdr) = play();
        let pane = herdr.id("term_65e1d436ba3ba3").unwrap();
        let mut out = Vec::new();
        herdr.receive(&mut model, Channel::Pane(pane), line.as_bytes(), &mut out).unwrap();
        assert_eq!(out, vec![]);
        herdr.ended(pane)
    }).collect();
    assert_eq!(ended, [true, true, false]);
}

/// A seek is the pane's position from when it is asked (a scroll is a state change, last one wins: mosh.md "Small
/// things"), not only once herdr says so: herdr sends the scrolled frame before its scroll_changed, and a state
/// published in between called the pane at the bottom (4263: the app's scrollbar went back down, its next scroll a
/// no-op). The asked offset holds within the pane's history; a pane herdr told no history of has none.
#[test]
fn a_seek_is_the_panes_history_position_until_herdr_says_otherwise() {
    let snapshot = fixture("herdr-moves").into_iter().filter(|(received, channel, line)| *received && channel == "control" && line.windows(16).any(|s| s == b"session_snapshot")).last().unwrap().2;
    let moved = String::from_utf8(snapshot).unwrap().replacen(r#""offset_from_bottom":0,"max_offset_from_bottom":0"#, r#""offset_from_bottom":7,"max_offset_from_bottom":300"#, 1);
    let mut model = Model::new();
    let mut herdr = Herdr::new(true, backend(&mut model, "herdr"));
    herdr.receive(&mut model, Channel::Control, moved.as_bytes(), &mut Vec::new()).unwrap();
    let scrolled = herdr.histories.iter().find(|(_, h)| h.max == 300).map(|(id, _)| *id).unwrap();
    let seen = [40, 900, 0].map(|offset| { herdr.seek(scrolled, offset); herdr.history(scrolled) });
    assert_eq!(seen, [40, 300, 0].map(|offset| Some(crate::History { offset, max: 300 })));
    herdr.seek(9999, 5);
    assert_eq!(herdr.history(9999), None);
}

/// A snapshot asked before a seek reports the pane where it was then: the seek stays the position until a report
/// asked after it, or herdr's own scroll_changed, says otherwise (a snapshot in flight undid the seek: 4263's failure,
/// in a narrower window).
#[test]
fn a_snapshot_asked_before_a_seek_does_not_undo_it() {
    let snapshot = fixture("herdr-moves").into_iter().filter(|(received, channel, line)| *received && channel == "control" && line.windows(16).any(|s| s == b"session_snapshot")).last().unwrap().2;
    let moved = String::from_utf8(snapshot).unwrap().replacen(r#""offset_from_bottom":0,"max_offset_from_bottom":0"#, r#""offset_from_bottom":7,"max_offset_from_bottom":300"#, 1);
    let mut model = Model::new();
    let mut herdr = Herdr::new(true, backend(&mut model, "herdr"));
    herdr.receive(&mut model, Channel::Control, moved.as_bytes(), &mut Vec::new()).unwrap();
    let scrolled = herdr.histories.iter().find(|(_, h)| h.max == 300).map(|(id, _)| *id).unwrap();
    herdr.asking = true;
    herdr.seek(scrolled, 40);
    herdr.receive(&mut model, Channel::Control, moved.as_bytes(), &mut Vec::new()).unwrap();
    let kept = herdr.history(scrolled);
    herdr.sought(scrolled);
    herdr.receive(&mut model, Channel::Control, moved.as_bytes(), &mut Vec::new()).unwrap();
    assert_eq!((kept, herdr.history(scrolled)), (Some(crate::History { offset: 40, max: 300 }), Some(crate::History { offset: 7, max: 300 })));
}

/// A seek's hold on its pane lasts as long as the snapshot asked before it, whatever ends that request: an answer that
/// does not read (no snapshot in it) ends it as a good one does, so the next snapshot says what herdr says.
#[test]
fn a_snapshot_answer_that_does_not_read_still_ends_a_seeks_hold() {
    let snapshot = fixture("herdr-moves").into_iter().filter(|(received, channel, line)| *received && channel == "control" && line.windows(16).any(|s| s == b"session_snapshot")).last().unwrap().2;
    let moved = String::from_utf8(snapshot).unwrap().replacen(r#""offset_from_bottom":0,"max_offset_from_bottom":0"#, r#""offset_from_bottom":7,"max_offset_from_bottom":300"#, 1);
    let mut model = Model::new();
    let mut herdr = Herdr::new(true, backend(&mut model, "herdr"));
    herdr.receive(&mut model, Channel::Control, moved.as_bytes(), &mut Vec::new()).unwrap();
    let scrolled = herdr.histories.iter().find(|(_, h)| h.max == 300).map(|(id, _)| *id).unwrap();
    herdr.asking = true;
    herdr.seek(scrolled, 40);
    herdr.sought(scrolled);
    let failed = herdr.receive(&mut model, Channel::Control, br#"{"result":{"type":"session_snapshot"}}"#, &mut Vec::new()).is_err();
    herdr.receive(&mut model, Channel::Control, moved.as_bytes(), &mut Vec::new()).unwrap();
    assert_eq!((failed, herdr.history(scrolled)), (true, Some(crate::History { offset: 7, max: 300 })));
}

/// A seek holds its pane's position until herdr answered its pane.scroll (`sought`), and through the snapshot already
/// on its way then: one asked after the seek but answered before herdr took it is from before it. Trial 4c517182
/// HerdrLocalLayoutTests: the seek waited behind a pane.focus, two snapshots asked meanwhile said offset 0, and the
/// scrollbar went to the bottom while herdr was at the top. After that a snapshot says what herdr says.
#[test]
fn a_seek_holds_until_herdr_answered_it() {
    let snapshot = fixture("herdr-moves").into_iter().filter(|(received, channel, line)| *received && channel == "control" && line.windows(16).any(|s| s == b"session_snapshot")).last().unwrap().2;
    let moved = String::from_utf8(snapshot).unwrap().replacen(r#""offset_from_bottom":0,"max_offset_from_bottom":0"#, r#""offset_from_bottom":7,"max_offset_from_bottom":300"#, 1);
    let mut model = Model::new();
    let mut herdr = Herdr::new(true, backend(&mut model, "herdr"));
    herdr.receive(&mut model, Channel::Control, moved.as_bytes(), &mut Vec::new()).unwrap();
    let scrolled = herdr.histories.iter().find(|(_, h)| h.max == 300).map(|(id, _)| *id).unwrap();
    herdr.seek(scrolled, 40);
    let mut seen = Vec::new();
    for answered in [false, true, false] {
        if answered {
            herdr.asking = true;
            herdr.sought(scrolled);
        }
        herdr.receive(&mut model, Channel::Control, moved.as_bytes(), &mut Vec::new()).unwrap();
        seen.push(herdr.history(scrolled).map(|h| h.offset));
    }
    assert_eq!(seen, [Some(40), Some(40), Some(7)]);
}

/// A tab's layout is herdr's own (its splits' rects), never its terminals' sizes: a pane whose controller draws at
/// another size (a frame at that size) changes that pane's size alone, its window's layout and dividers stay.
#[test]
fn a_frame_at_another_size_leaves_its_windows_layout() {
    let (_, _, mut model, mut herdr) = play();
    let (window, layout) = model
        .nodes()
        .iter()
        .find_map(|(&id, node)| match &node.body {
            Body::Window(window) => window.layout.clone().filter(|layout| matches!(layout.cell, crate::Cell::Split(..))).map(|layout| (id, layout)),
            _ => None,
        })
        .expect("the recording ends with a split tab");
    let pane = layout.panes()[0];
    for (seq, (cols, rows)) in [(103u16, 25u16), (146, 44), (40, 13)].into_iter().enumerate() {
        let frame = format!(r#"{{"type":"terminal.frame","encoding":"ansi","full":true,"bytes":"","seq":{},"width":{cols},"height":{rows}}}"#, 1_000_000 + seq);
        herdr.receive(&mut model, Channel::Pane(pane), frame.as_bytes(), &mut Vec::new()).unwrap();
        model.commit();
        let Body::Window(shown) = &model.node(window).unwrap().body else { unreachable!() };
        let Body::Pane(drawn) = &model.node(pane).unwrap().body else { unreachable!() };
        assert_eq!((shown.layout.as_ref(), drawn.cols, drawn.rows), (Some(&layout), cols, rows));
    }
}
