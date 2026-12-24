use super::*;
use crate::model::Event;
use crate::testing::{Diff, History, Random, Record, backend, fixture};
use crate::{Axis, simd};

const FIXTURES: [&str; 5] = [
    "tmux-control",
    "tmux-layouts",
    "tmux-session",
    "tmux-find",
    "tmux-tui",
];

#[test]
fn a_clients_chosen_pane_survives_another_clients_selection() {
    use super::format::{Field, Record as Fields};
    let mut model = Model::new();
    let mut tmux = Tmux::new(false, backend(&mut model, "tmux"));
    let window = tmux.window(&mut model, "@1").unwrap();
    let first = tmux.pane(&mut model, "%1").unwrap();
    let second = tmux.pane(&mut model, "%2").unwrap();
    let leaf = |pane| Layout { x:0, y:0, cols:40, rows:24, cell:Cell::Pane(pane) };
    model.edit(window, |w:&mut Window| {
        w.layout = Some(Layout { x:0, y:0, cols:81, rows:24, cell:Cell::Split(Axis::Columns,vec![leaf(first),leaf(second)]) });
        w.active = Some(first);
    });
    let fields = [Some(Field::WindowId),Some(Field::PaneId)];
    let active = |model:&Model| match &model.node(window).unwrap().body { Body::Window(w)=>w.active, _=>None };
    let mut out = Vec::new();
    // Until this client chooses, ordinary snapshots follow tmux.
    tmux.record(&mut model,Scope::Windows,&Fields::new(&fields,b"@1|%2"),&mut Vec::new());
    assert_eq!(active(&model),Some(second));
    tmux.command(&mut model,Command::Focus(first),&mut out).unwrap();
    tmux.record(&mut model,Scope::Windows,&Fields::new(&fields,b"@1|%2"),&mut Vec::new());
    assert_eq!(active(&model),Some(first));
    tmux.receive(&mut model,Channel::Control,b"%window-pane-changed @1 %2\n",&mut out).unwrap();
    assert_eq!(active(&model),Some(first));
    // A snapshot confirming our own change may change the pane, as upstream does.
    tmux.steering(true);
    tmux.record(&mut model,Scope::Windows,&Fields::new(&fields,b"@1|%2"),&mut Vec::new());
    assert_eq!(active(&model),Some(second));
    tmux.steering(false);
    tmux.command(&mut model,Command::Focus(first),&mut out).unwrap();
    model.remove(first);
    tmux.record(&mut model,Scope::Windows,&Fields::new(&fields,b"@1|%2"),&mut Vec::new());
    assert_eq!(active(&model),Some(second));
    tmux.prune(&model);
    assert_eq!(tmux.chosen.get(&window),Some(&second));
    model.remove(second);
    tmux.prune(&model);
    assert!(!tmux.chosen.contains_key(&window));
}

/// Plays a recording into an observing adapter, one commit per line. Returns the model's history, the state before
/// each `%exit` and at the end, and the output as (tmux pane, bytes) runs.
/// Output as (tmux pane, bytes) runs.
type Runs = Vec<(String, Vec<u8>)>;

fn play(records: &[Record]) -> (History, Vec<String>, Runs, Model) {
    let mut model = Model::new();
    let mut tmux = Tmux::new(false, backend(&mut model, "tmux"));
    let mut history = History::default();
    history.record(&model);
    let (mut states, mut output) = (Vec::new(), Vec::<(String, Vec<u8>)>::new());
    let mut out = Vec::new();
    for (received, _, line) in records {
        if !received {
            tmux.sent(Channel::Control, line);
            continue;
        }
        if line.starts_with(b"%exit") {
            states.push(model.to_string());
        }
        tmux.receive(&mut model, Channel::Control, line, &mut out)
            .unwrap();
        model.commit();
        history.record(&model);
        for event in model.events() {
            if let Event::Output(pane, bytes) = event {
                let key = tmux.keys.key(pane).unwrap().to_owned();
                match output.last_mut() {
                    Some((last, run)) if *last == key => run.extend(bytes),
                    _ => output.push((key, bytes)),
                }
            }
        }
    }
    assert_eq!(out, vec![]);
    states.push(model.to_string());
    (history, states, output, model)
}

/// What the recording's `%output` lines hold, decoded on their own, as (tmux pane, bytes) runs.
fn recorded_output(records: &[Record]) -> Vec<(String, Vec<u8>)> {
    let mut runs: Vec<(String, Vec<u8>)> = Vec::new();
    for (_, _, line) in records
        .iter()
        .filter(|r| r.0 && r.2.starts_with(b"%output %"))
    {
        // A pty can double the `\r` it puts before `\n` (the recordings hold some `\r\r\n`): every one goes.
        let line = &line[..line
            .iter()
            .rposition(|b| *b != b'\r')
            .map_or(0, |at| at + 1)];
        let end = 8 + line[8..].iter().position(|b| *b == b' ').unwrap();
        let key = String::from_utf8(line[8..end].to_vec()).unwrap();
        let mut bytes = Vec::new();
        simd::plain::unescape(&line[end + 1..], &mut bytes).unwrap();
        match runs.last_mut() {
            Some((last, run)) if *last == key => run.extend(bytes),
            _ => runs.push((key, bytes)),
        }
    }
    runs.retain(|(_, bytes)| !bytes.is_empty());
    runs
}

#[test]
fn output_reaches_the_pane_it_was_written_to() {
    for name in FIXTURES {
        let records = fixture(name);
        let (_, _, output, _) = play(&records);
        assert_eq!(output, recorded_output(&records), "{name}");
    }
}

/// Every recording's history, delivered with loss and reordering, keeps receivers whole.
#[test]
fn recorded_histories_survive_any_delivery() {
    for (index, name) in FIXTURES.iter().enumerate() {
        let (history, _, _, model) = play(&fixture(name));
        history.in_order();
        for round in 0..4 {
            history.deliver(&mut Random::new(index as u64 * 10 + round), &model);
        }
    }
}

#[test]
fn recorded_sessions_end_in_their_recorded_state() {
    let states: Vec<Vec<String>> = FIXTURES.iter().map(|name| play(&fixture(name)).1).collect();
    let expected: Vec<Vec<&str>> = vec![
        vec![
            r#"0@71 "" root active=1 [1]
  1@71 "tmux:host" backend "tmux" "tmux" active=11 [2, 11]
    2@69 "$0" session "native" active=3 [3]
      3@66 "$0:@0" window "bash" active=5 - 109x42+0+0(30x42+0+0:4 | 78x42+31+0:5)
        4@53 "$0:%0" pane "test.local" 30x42 a command="bash" directory="/" tty="/dev/ttys008"
        5@54 "$0:%1" pane "test.local" 78x42 a command="bash" directory="/" tty="/dev/ttys012"
    11@71 "1:group:3C152DD5-7420-4F82-BA87-D9A8B657107A" session "/" active=9 [9]
      9@71 "$0:@2" window "tmux" active=10 - 80x24+0+0:10
        10@71 "$0:%3" pane "/" 80x24 a command="" directory="/" tty="/dev/ttys014"
"#,
            r#"0@100 "" root active=1 [1]
  1@100 "tmux:host" backend "tmux" "tmux" active=18 [12, 18]
    12@100 "$0" session "native" active=13 [13]
      13@100 "$0:@0" window "bash" active=14 - 109x42+0+0(30x42+0+0:15 | 78x42+31+0:14)
        15@95 "$0:%0" pane "test.local" 30x42 a command="Python" directory="/" tty="/dev/ttys008"
        14@96 "$0:%1" pane "test.local" 78x42 a command="bash" directory="/" tty="/dev/ttys012"
    18@97 "1:group:3C152DD5-7420-4F82-BA87-D9A8B657107A" session "/" active=16 [16]
      16@97 "$0:@2" window "zsh" active=17 - 111x44+0+0:17
        17@97 "$0:%3" pane "/" 111x44 a command="zsh" directory="/" tty="/dev/ttys014"
"#,
            r#"0@179 "" root active=1 [1]
  1@179 "tmux:host" backend "tmux" "tmux" active=25 [19, 25]
    19@178 "$0" session "native" active=20 [20]
      20@178 "$0:@0" window "bash" active=21 - 121x43+0+0(37x43+0+0:22 | 83x43+38+0:21)
        22@176 "$0:%0" pane "PENDING_TITLE" 37x43 a command="Python" directory="/" tty="/dev/ttys008"
        21@176 "$0:%1" pane "test.local" 83x43 a command="bash" directory="/" tty="/dev/ttys012"
    25@150 "1:group:3C152DD5-7420-4F82-BA87-D9A8B657107A" session "/" active=23 [23]
      23@150 "$0:@2" window "zsh" active=24 - 111x44+0+0:24
        24@150 "$0:%3" pane "/" 111x44 a command="zsh" directory="/" tty="/dev/ttys014"
"#,
            r#"0@180 "" root active=1 [1]
  1@180 "tmux:host" backend "tmux" "tmux" active=- []
"#,
        ],
        vec![
            r#"0@51 "" root active=1 [1]
  1@51 "tmux:host" backend "tmux" "tmux" active=2 [2]
    2@51 "$0" session "edge" active=9 [3, 5, 7, 9]
      3@37 "$0:@0" window "bash" active=4 - 54x20+0+0:4
        4@37 "$0:%0" pane "test.local" 54x20 a command="bash" directory="/" tty="/dev/ttys008"
      5@39 "$0:@1" window "tab-1" renamed active=6 - 54x20+0+0:6
        6@39 "$0:%1" pane "test.local" 54x20 a command="bash" directory="/" tty="/dev/ttys009"
      7@28 "$0:@2" window "tab-2" renamed active=8 - 54x20+0+0:8
        8@28 "$0:%2" pane "test.local" 54x20 a command="bash" directory="/" tty="/dev/ttys010"
      9@29 "$0:@3" window "tab-3" renamed active=10 - 54x20+0+0:10
        10@29 "$0:%3" pane "test.local" 54x20 a command="bash" directory="/" tty="/dev/ttys011"
"#,
            r#"0@52 "" root active=1 [1]
  1@52 "tmux:host" backend "tmux" "tmux" active=- []
"#,
        ],
        vec![
            r#"0@44 "" root active=1 [1]
  1@44 "tmux:host" backend "tmux" "tmux" active=14 [14]
    14@44 "1:group:99420E2E-0266-47BF-8139-688573307025" session "/" active=11 [9, 11]
      9@39 "$1:@2" window "other-first" renamed active=10 - 80x24+0+0:10
        10@39 "$1:%3" pane "test.local" 80x24 - command="bash" directory="/" tty="/dev/ttys016"
      11@44 "$1:@3" window "other-active" renamed active=12 - 111x44+0+0:12
        12@44 "$1:%4" pane "test.local" 111x44 a command="bash" directory="/" tty="/dev/ttys017"
unplaced 8@29 "$1" session "other" active=- []
"#,
            r#"0@45 "" root active=1 [1]
  1@45 "tmux:host" backend "tmux" "tmux" active=- []
"#,
        ],
        vec![
            r#"0@14 "" root active=1 [1]
  1@14 "tmux:host" backend "tmux" "tmux" active=2 [2]
    2@14 "$0" session "edge" active=3 [3]
      3@14 "$0:@0" window "bash" active=4 - 111x44+0+0:4
        4@14 "$0:%0" pane "test.local" 111x44 a command="bash" directory="/Users/dev/src/dispatch/build/tmux-output-validation/tree" tty="/dev/ttys008"
"#,
        ],
        vec![
            r#"0@7 "" root active=1 [1]
  1@7 "tmux:host" backend "tmux" "tmux" active=2 [2]
    2@7 "$0" session "edge" active=- [4]
      4@7 "$0:@0" window "pi" active=- - 111x44+0+0:3
        3@6 "$0:%0" pane "" 111x44 a command="" directory=""
"#,
        ],
    ];
    assert_eq!(states, expected);
}

/// The first lines of a recorded control session: the DCS start, the attach reply, `%session-changed`.
fn opening() -> Vec<Vec<u8>> {
    fixture("tmux-layouts")
        .into_iter()
        .filter(|r| r.0)
        .map(|r| r.2)
        .take(3)
        .collect()
}

/// A driving adapter subscribes and asks for a snapshot once control mode starts (the DCS line of `tmux -CC` in a
/// terminal, or `start` for a client launched as `tmux -C`), and asks again (once) when a notification leaves
/// something unknown while a snapshot is on its way.
#[test]
fn driving_subscribes_and_asks_for_snapshots() {
    let mut model = Model::new();
    let mut launched = Tmux::new(true, backend(&mut model, "tmux"));
    let mut started = Vec::new();
    launched.start(&mut model, &mut started);
    let mut tmux = Tmux::new(true, backend(&mut model, "tmux"));
    let mut out = Vec::new();
    for line in opening() {
        tmux.receive(&mut model, Channel::Control, &line, &mut out)
            .unwrap();
    }
    let lines: Vec<String> = out
        .iter()
        .map(|o| match o {
            Out::Write(Channel::Control, line) => String::from_utf8(line.clone()).unwrap(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        lines,
        SUBSCRIBE
            .iter()
            .chain(&SNAPSHOT)
            .map(|line| line.to_string())
            .collect::<Vec<_>>()
    );
    assert_eq!(started, out);
    let add = fixture("tmux-layouts")
        .into_iter()
        .find(|r| r.2.starts_with(b"%window-add"))
        .unwrap()
        .2;
    out.clear();
    tmux.receive(&mut model, Channel::Control, &add, &mut out)
        .unwrap();
    assert_eq!(
        out,
        vec![],
        "a snapshot is already on its way: no second one yet"
    );
}

/// Each command as tmux commands, on the state a recording left.
#[test]
fn commands_become_tmux_commands() {
    let records = fixture("tmux-layouts");
    let before_exit = records
        .iter()
        .position(|r| r.2.starts_with(b"%exit"))
        .unwrap();
    let mut model = Model::new();
    let mut tmux = Tmux::new(false, backend(&mut model, "tmux"));
    let mut out = Vec::new();
    for (received, _, line) in &records[..before_exit] {
        if *received {
            tmux.receive(&mut model, Channel::Control, line, &mut out)
                .unwrap();
        } else {
            tmux.sent(Channel::Control, line);
        }
    }
    model.commit();
    let id = |key: &str| tmux.id(key).unwrap();
    let (session, window, pane) = (id("$0"), id("@1"), id("%1"));
    // Keys a recorded client typed (`send-keys -H -t %N <hex>...`), typed again.
    let recorded = fixture("tmux-control")
        .into_iter()
        .find(|r| !r.0 && r.2.starts_with(b"send-keys -H"))
        .unwrap()
        .2;
    let recorded = String::from_utf8(recorded).unwrap();
    let typed: Vec<u8> = recorded
        .split(' ')
        .skip(4)
        .map(|hex| u8::from_str_radix(hex, 16).unwrap())
        .collect();
    let typed = &typed;
    let commands = [
        Command::Create { parent: session },
        Command::Create {
            parent: model.node(session).unwrap().parent.unwrap(),
        },
        Command::Split {
            pane,
            axis: Axis::Columns,
        },
        Command::Split {
            pane,
            axis: Axis::Rows,
        },
        Command::Focus(pane),
        Command::Focus(window),
        Command::Focus(session),
        Command::Resize {
            id: window,
            cols: 100,
            rows: 30,
        },
        Command::Resize {
            id: pane,
            cols: 40,
            rows: 10,
        },
        Command::Rename {
            id: window,
            name: "a \"b\" $c #d",
        },
        Command::Rename {
            id: pane,
            name: "t",
        },
        Command::Rename {
            id: session,
            name: "s",
        },
        Command::Input { pane, bytes: typed },
        Command::Attach {
            pane,
            cols: 1,
            rows: 1,
        },
        Command::Detach(pane),
        Command::Close(pane),
        Command::Close(window),
        Command::Close(session),
        Command::Focus(999),
    ];
    let results: Vec<String> = commands
        .iter()
        .map(|command| {
            let mut out = Vec::new();
            let result = tmux.command(&mut model, *command, &mut out);
            let lines: Vec<String> = out
                .iter()
                .map(|o| match o {
                    Out::Write(Channel::Control, line) => {
                        String::from_utf8_lossy(line).into_owned()
                    }
                    other => format!("{other:?}"),
                })
                .collect();
            format!("{result:?} {}", lines.join(" / "))
        })
        .collect();
    let expected = [
        r#"Ok(()) new-window -a -t "\$0""#,
        "Err(Unsupported) ",
        "Ok(()) split-window -h -t %1",
        "Ok(()) split-window -v -t %1",
        "Ok(()) select-window -t @1 / select-pane -t %1",
        "Ok(()) select-window -t @1",
        r#"Ok(()) switch-client -t "\$0""#,
        "Ok(()) refresh-client -C @1:100x30",
        "Ok(()) resize-pane -t %1 -x 40 -y 10",
        r#"Ok(()) rename-window -t @1 "a \"b\" \$c ##d""#,
        r#"Ok(()) select-pane -t %1 -T "t""#,
        r#"Ok(()) rename-session -t "\$0" "s""#,
        "Ok(()) send-keys -H -t %1 70 72 69 6e 74 66 20 27 4e 41 54 49 56 45 5f 25 73 5c 6e 27 20 49 4e 50 55 54",
        "Ok(()) ",
        "Ok(()) ",
        "Ok(()) kill-pane -t %1",
        "Ok(()) kill-window -t @1",
        r#"Ok(()) kill-session -t "\$0""#,
        "Err(Unknown) ",
    ];
    assert_eq!(results, expected);
}

/// What the recorded helper reported to the app at each point, against the model fed the same lines.
#[test]
fn matches_what_the_helper_reported() {
    let results: Vec<(&str, usize, usize, Vec<Diff>)> =
        ["tmux-control", "tmux-layouts", "tmux-session", "tmux-find"]
            .into_iter()
            .map(|name| {
                let (compared, skipped, failures) =
                    crate::testing::compare(name, &|k| Box::new(Tmux::new(false, k)), false);
                (name, compared, skipped, failures)
            })
            .collect();
    let expected: Vec<(&str, usize, usize, Vec<Diff>)> = vec![
        ("tmux-control", 35, 3, vec![]),
        ("tmux-layouts", 16, 0, vec![]),
        ("tmux-session", 14, 0, vec![]),
        ("tmux-find", 4, 0, vec![]),
    ];
    assert_eq!(results, expected);
}

/// A window unlink which leaves a link in this client's session is %window-close.
/// The helper keeps it and refreshes (client.rs); only %unlinked-window-close removes it.
#[test]
fn window_close_keeps_a_window_still_linked_in_the_session() {
    let records = fixture("tmux-linked");
    let mut model = Model::new();
    let mut tmux = Tmux::new(false, crate::testing::backend(&mut model, "tmux"));
    let mut out = Vec::new();
    let mut checked = 0;
    for (received, _, line) in records {
        let before = model.snapshot();
        let unlink = line.starts_with(b"%window-close ");
        if unlink {
            assert!(tmux.id("@0").is_some());
        }
        if received {
            tmux.receive(&mut model, Channel::Control, &line, &mut out).unwrap();
        } else {
            tmux.sent(Channel::Control, &line);
        }
        model.commit();
        if unlink {
            assert_eq!(model.snapshot(), before);
            checked += 1;
        }
    }
    assert_eq!(checked, 1);
}

/// Giving list-windows the current session explicitly does not change tmux's reply.
#[test]
fn a_snapshot_targeting_the_current_session_keeps_the_same_tree() {
    let mut queries = 0;
    let records: Vec<_> = fixture("tmux-find").into_iter().take_while(|r| {
        if !r.0 && r.2.starts_with(b"list-windows -F ") { queries += 1; }
        queries < 2
    }).collect();
    let (_, _, _, expected) = play(&records);
    let records: Vec<_> = records.into_iter().map(|(received, channel, line)| {
        let line = if !received {
            String::from_utf8(line).unwrap()
                .replace("list-windows -F ", "list-windows -t \"$0\" -F ").into_bytes()
        } else { line };
        (received, channel, line)
    }).collect();
    let (_, _, _, actual) = play(&records);
    let view = |model: &Model| crate::testing::shown(model, true, &|_| true).to_string();
    assert_eq!(view(&actual), view(&expected));
}

/// Exact session names and IDs are equivalent; foreign, filtered and identity-free replies cannot clear our tree.
#[test]
fn window_queries_keep_their_session_and_completeness() {
    let mut queries = 0;
    let records: Vec<_> = fixture("tmux-find").into_iter().take_while(|r| {
        if !r.0 && r.2.starts_with(b"list-windows -F ") { queries += 1; }
        queries < 2
    }).collect();
    let (_, _, _, expected) = play(&records);
    let snapshot = expected.snapshot();
    let session = snapshot.nodes.values().find_map(|node| match &node.body {
        Body::Session(session) => Some((&node.key, &session.name)),
        _ => None,
    }).unwrap();
    let empty = records.windows(2).find(|r| r[0].0 && r[1].0 && r[0].2.starts_with(b"%begin ") && r[1].2.starts_with(b"%end ")).unwrap();
    let cases = [
        (format!("-t \"{}\"", session.0), None),
        (format!("-t \"{}\"", session.1), None),
        (format!("-t \"={}\"", session.1), None),
        (String::new(), Some("list-windows -t \"$999\" -F \"#{window_id}\"")),
        (String::new(), Some("list-windows -f 0 -F \"#{window_id}\"")),
        (String::new(), Some("list-windows -F \"\"")),
    ];
    let mut views = Vec::new();
    for (target, query) in &cases {
        let mut model = Model::new();
        let mut tmux = Tmux::new(false, backend(&mut model, "tmux"));
        let mut out = Vec::new();
        for (received, _, line) in &records {
            if *received {
                tmux.receive(&mut model, Channel::Control, line, &mut out).unwrap();
                model.commit();
            } else {
                let line = String::from_utf8(line.clone()).unwrap().replace("list-windows -F ", &format!("list-windows {target} -F "));
                tmux.sent(Channel::Control, line.as_bytes());
            }
        }
        if let Some(query) = query {
            tmux.sent(Channel::Control, query.as_bytes());
            for record in empty {
                tmux.receive(&mut model, Channel::Control, &record.2, &mut out).unwrap();
            }
            model.commit();
        }
        views.push(crate::testing::shown(&model, true, &|_| true).to_string());
    }
    assert_eq!(views, vec![crate::testing::shown(&expected, true, &|_| true).to_string(); cases.len()]);
}

#[test]
fn reply_storage_is_released_and_snapshot_bytes_are_shared() {
    let mut model = Model::new();
    let mut tmux = Tmux::new(true, backend(&mut model, "tmux"));
    let mut out = Vec::new();
    let mut send = |t: &mut Tmux, line: &[u8]| t.receive(&mut model, Channel::Control, line, &mut out);
    assert!(send(&mut tmux, b"%begin 1 1 /").is_err());
    send(&mut tmux, b"%begin 1 1 0").unwrap();
    send(&mut tmux, &vec![b'x'; REUSE + 1]).unwrap();
    send(&mut tmux, b"%end 1 1 0").unwrap();
    assert!(tmux.reply.2.capacity() <= REUSE);
    tmux.snapshot(&mut vec![]);
    let big = vec![b'x'; SNAPSHOT_BYTES / 2];
    send(&mut tmux, b"%begin 1 2 1").unwrap();
    send(&mut tmux, &big).unwrap();
    send(&mut tmux, b"%end 1 2 1").unwrap();
    assert!(tmux.reply.2.capacity() <= REUSE);
    send(&mut tmux, b"%begin 1 3 1").unwrap();
    assert!(send(&mut tmux, &big).is_err());
    assert!(tmux.snapshot.is_none());
}
