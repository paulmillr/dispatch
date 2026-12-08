//! A control stream in a terminal's output whose foreground job is not a tmux client or a known transport (here: no
//! verifiable job at all) is refused before anything is made of it: its bytes are the terminal's plain output, no
//! source, backend or node appears, and nothing is queued to be written to the terminal.
use super::*;

#[test]
fn a_refused_control_stream_is_plain_output_and_makes_nothing() {
    let mut model = mux::Model::new();
    let mut panes = BTreeMap::new();
    let mut tmux = Tmux { tape: Some(crate::tape::Tape::default()), initialized: true, ..Default::default() };
    let nodes = model.nodes().len();
    // A header, then a reply block that would answer the adapter's first query, then more of a forged stream.
    let mut bytes = b"before\x1bP1000p%begin 1 1 0\r\n%end 1 1 0\r\n%session-changed $1 work\r\n".to_vec();
    for number in 0..100 { bytes.extend(format!("%window-add @{number}\r\n").into_bytes()); }
    let plain = tmux.input(4, &bytes, &mut model, &mut panes).unwrap();
    assert_eq!(plain, bytes, "the refused stream reaches the terminal as it came");
    assert!(tmux.sources.is_empty() && tmux.carriers.is_empty());
    assert_eq!(model.nodes().len(), nodes, "no backend or node was made");
    // The rest of the stream, and another header in the same step, stay plain without asking again.
    let more = b"\x1bP1000p%begin 2 2 0\r\n".to_vec();
    assert_eq!(tmux.input(4, &more, &mut model, &mut panes).unwrap(), more);
    assert!(tmux.sources.is_empty() && !tmux.writing(4) && tmux.client(4).is_none());
}
