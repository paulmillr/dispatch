use super::*;

/// A screen whose bottom rows are blank keeps them: its reply ends in newlines (one per blank row), and each is a row.
/// Dropping one put the restored screen a row lower than the pane's (a second local saw "PANE-317" on row 1 of a pane
/// showing it on row 0: helper/ssh open.test.rs a_pane_launcher_outlives_its_local_and_the_next_local_finds_it).
#[test]
fn a_capture_keeps_its_blank_last_rows() {
    assert_eq!(rows(b"history\nPANE\n\n").unwrap(), [b"history".to_vec(), b"PANE".to_vec(), Vec::new(), Vec::new()]);
    assert_eq!(rows(b"PANE").unwrap(), [b"PANE".to_vec()]);
    assert_eq!(rows(b"").unwrap(), Vec::<Vec<u8>>::new());
}

#[test]
fn pane_budget_covers_output_resize_and_reconnect_and_reclaims_closed_panes() {
    let mut capture = Capture::default();
    let mut panes = BTreeMap::new();
    let large = mux::Pane { cols: 10_000, rows: 10_000, ..Default::default() };
    let small = mux::Pane { cols: 80, rows: 24, ..Default::default() };
    let count = (SOURCE_CELLS / term::MAX_CELLS) as u16;
    capture.pane(&mut panes, 0, &small, false).unwrap();
    for id in 1..count {
        let d = capture.pane(&mut panes, id, &large, false).unwrap().term.display();
        assert_eq!((d.cols, d.rows), (4096, 64));
    }
    capture.reconnect();
    assert!(capture.pane(&mut panes, count, &large, false).is_err());
    assert!(!panes.contains_key(&count));
    capture.pane(&mut panes, count, &small, false).unwrap();
    assert!(capture.pane(&mut panes, count, &large, true).is_err());
    panes.remove(&1);
    assert!(capture.pane(&mut panes, count, &large, true).is_ok());
}
