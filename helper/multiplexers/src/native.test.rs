use super::*;
use crate::Axis;
use crate::model::{Event, ROOT};
use crate::testing::{backend, fixture};

/// Real pane bytes: the first `%output` payloads of a recorded session, as a pty would give them.
fn bytes() -> Vec<u8> {
    let mut out = Vec::new();
    for (_, _, line) in fixture("tmux-tui")
        .iter()
        .filter(|r| r.0 && r.2.starts_with(b"%output %"))
        .take(20)
    {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let start = 8 + line[8..].iter().position(|b| *b == b' ').unwrap() + 1;
        crate::simd::plain::unescape(&line[start..], &mut out).unwrap();
    }
    out
}

/// The backend is node 1; the pty is created pane first, so: pane 2, window 3, session 4.
const PANE: Id = 2;
const WINDOW: Id = 3;
const SESSION: Id = 4;

#[test]
fn one_pty_is_one_session_window_and_pane() {
    let mut model = Model::new();
    let mut native = Native::new(backend(&mut model, "native"), None, "pty", 80, 24);
    let mut out = Vec::new();
    native.start(&mut model, &mut out);
    assert_eq!(model.commit(), 3);
    assert_eq!(
        model.to_string(),
        "0@3 \"\" root active=1 [1]\n  1@3 \"native:host\" backend \"native\" \"native\" active=4 [4]\n    \
         4@3 \"pty/session\" session \"\" active=3 [3]\n      3@3 \"pty/window\" window \"\" active=2 - 80x24+0+0:2\n        \
         2@3 \"pty\" pane \"\" 80x24 - command=\"\" directory=\"\"\n"
    );
    let bytes = bytes();
    native
        .receive(&mut model, Channel::Pane(PANE), &bytes[..10], &mut out)
        .unwrap();
    native
        .receive(&mut model, Channel::Pane(PANE), &bytes[10..], &mut out)
        .unwrap();
    assert_eq!(
        native.receive(&mut model, Channel::Control, &bytes, &mut out),
        Err(Error::Unknown)
    );
    assert_eq!(
        model.events(),
        vec![
            Event::Resized(PANE, 80, 24),
            Event::Output(PANE, bytes.clone())
        ]
    );
    let commands = [
        Command::Input {
            pane: PANE,
            bytes: &bytes[..5],
        },
        Command::Resize {
            id: PANE,
            cols: 100,
            rows: 30,
        },
        Command::Resize {
            id: WINDOW,
            cols: 90,
            rows: 20,
        },
        Command::Rename {
            id: WINDOW,
            name: "w",
        },
        Command::Focus(PANE),
        Command::Attach {
            pane: PANE,
            cols: 1,
            rows: 1,
        },
        Command::Detach(PANE),
        Command::Split {
            pane: PANE,
            axis: Axis::Rows,
        },
        Command::Create { parent: SESSION },
        Command::Input {
            pane: WINDOW,
            bytes: b"",
        },
    ];
    let results: Vec<_> = commands
        .iter()
        .map(|command| native.command(&mut model, *command, &mut out))
        .collect();
    let ok = Ok(());
    let unsupported = Err(Error::Unsupported);
    assert_eq!(
        results,
        vec![
            ok,
            ok,
            ok,
            ok,
            ok,
            ok,
            ok,
            unsupported,
            unsupported,
            Err(Error::Unknown)
        ]
    );
    assert_eq!(
        model.events(),
        vec![Event::Resized(PANE, 100, 30), Event::Resized(PANE, 90, 20)]
    );
    assert_eq!(model.commit(), 4);
    assert_eq!(
        model.to_string(),
        "0@4 \"\" root active=1 [1]\n  1@4 \"native:host\" backend \"native\" \"native\" active=4 [4]\n    \
         4@4 \"pty/session\" session \"\" active=3 [3]\n      3@4 \"pty/window\" window \"w\" active=2 - 90x20+0+0:2\n        \
         2@4 \"pty\" pane \"\" 90x20 a command=\"\" directory=\"\"\n"
    );
    // Output while nobody showed the pane left ACTIVITY (a). Closing ends the pty and the session with it.
    native
        .command(&mut model, Command::Close(SESSION), &mut out)
        .unwrap();
    assert_eq!(
        out,
        vec![
            Out::Write(Channel::Pane(PANE), bytes[..5].to_vec()),
            Out::Resize {
                pane: PANE,
                cols: 100,
                rows: 30
            },
            Out::Resize {
                pane: PANE,
                cols: 90,
                rows: 20
            },
            Out::Close(PANE),
        ]
    );
    assert_eq!(model.events(), vec![Event::Closed(PANE)]);
    assert_eq!(model.commit(), 5);
    assert_eq!(
        model.to_string(),
        "0@5 \"\" root active=1 [1]\n  1@5 \"native:host\" backend \"native\" \"native\" active=- []\n"
    );
    let _ = ROOT;
}
