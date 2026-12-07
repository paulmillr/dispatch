use super::Tmux;
use crate::testing::compare;

#[test]
fn notifications_before_session_binding_keep_scoped_identity() {
    assert_eq!(
        compare("tmux-startup", &|id| Box::new(Tmux::new(false, id)), false),
        (6, 1, Vec::new())
    );
}

#[test]
fn native_terminal_grids_are_independent_of_layout_rectangles() {
    assert_eq!(
        compare("tmux-border", &|id| Box::new(Tmux::new(false, id)), false),
        (7, 0, Vec::new())
    );
}
