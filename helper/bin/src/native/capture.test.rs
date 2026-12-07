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
