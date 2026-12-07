//! 0.1.9 helper/core/src/helper/activity.test.rs on ours: what a client with the chat list open is told.
use super::*;

fn row(chat: u32, busy: bool, reply_ms: Option<i64>) -> api::ChatRow {
    api::ChatRow { chat, terminal: Some(chat as u16), harness: "Claude".into(), title: None, cwd: None, busy, attention: None,
        preview: None, time_ms: None, activity: None, waiting: false, reply_ms, state_error: None, history_error: None }
}
fn list(rows: &[api::ChatRow]) -> api::ChatList { api::ChatList { chats: rows.to_vec() } }

/// activity.test.rs:50 (ba4c94696), ours per chat row of the pushed list.
#[test]
fn changes_of_one_terminal_reach_list_clients_at_most_every_window() {
    let mut window = Window::default();
    let start = 1_000;
    assert_eq!(window.tell(list(&[row(1, true, None)]), start), (list(&[row(1, true, None)]), None));
    // Nothing changed: the same list, nothing held.
    assert_eq!(window.tell(list(&[row(1, true, None)]), start), (list(&[row(1, true, None)]), None));

    // Three changes within the window: held until it ends, then told once as they ended.
    let soon = start + 100;
    assert_eq!(window.tell(list(&[row(1, false, Some(1_000))]), soon), (list(&[row(1, true, None)]), Some(start + WINDOW)));
    assert_eq!(window.tell(list(&[row(1, false, Some(2_000))]), soon + 100), (list(&[row(1, true, None)]), Some(start + WINDOW)));
    assert_eq!(window.tell(list(&[row(1, false, Some(2_000))]), start + WINDOW), (list(&[row(1, false, Some(2_000))]), None));

    // A change undone within the window is not told.
    let later = start + WINDOW + 50;
    assert_eq!(window.tell(list(&[row(1, true, Some(2_000))]), later), (list(&[row(1, false, Some(2_000))]), Some(start + 2 * WINDOW)));
    assert_eq!(window.tell(list(&[row(1, false, Some(2_000))]), start + 2 * WINDOW), (list(&[row(1, false, Some(2_000))]), None));
}

/// The window is each chat's own (0.1.9: per terminal): another chat's change, while one is held, is told at once.
#[test]
fn another_chats_change_is_told_while_one_is_held() {
    let mut window = Window::default();
    let _ = window.tell(list(&[row(1, true, None), row(2, true, None)]), 0);
    assert_eq!(window.tell(list(&[row(1, false, None), row(2, true, None)]), 600), (list(&[row(1, false, None), row(2, true, None)]), None));
    assert_eq!(window.tell(list(&[row(1, true, None), row(2, false, None)]), 610),
               (list(&[row(1, false, None), row(2, false, None)]), Some(600 + WINDOW)));
}

/// activity.test.rs:86 another_conversation_starts_its_row_again_and_ended_ones_go, and :77 a_change_nobody_lists_is_taken_as_told:
/// a new chat's row is told at once, a gone one goes at once, and a client that opens the list is told it whole.
#[test]
fn another_conversation_starts_its_row_again_and_ended_ones_go() {
    let mut window = Window::default();
    let _ = window.tell(list(&[row(1, true, None)]), 0);
    assert_eq!(window.tell(list(&[row(1, true, None), row(2, true, None)]), 10), (list(&[row(1, true, None), row(2, true, None)]), None));
    assert_eq!(window.tell(list(&[row(2, true, None)]), 20), (list(&[row(2, true, None)]), None));
    // Gone and back within the window: a new row, told at once.
    assert_eq!(window.tell(list(&[row(1, false, None), row(2, true, None)]), 30), (list(&[row(1, false, None), row(2, true, None)]), None));
    // A client opening the list now is told all of it.
    let mut opened = Window::default();
    assert_eq!(opened.tell(list(&[row(1, false, None), row(2, true, None)]), 31), (list(&[row(1, false, None), row(2, true, None)]), None));
}

/// 0.1.9 helper/harnesses/claude/src/archive.test.rs:477 a_listed_transcript_publishes_its_row_only_when_what_it_shows_changes
/// (api.rs Overview::differs: preview, reply, title): a newer record that is no answer (a tool result) moves only the row's
/// time, which is not told; the next real change carries it.
#[test]
fn a_newer_record_alone_is_not_told() {
    let mut window = Window::default();
    let timed = |chat: u32, reply: Option<i64>, time: Option<i64>| api::ChatRow { time_ms: time, ..row(chat, false, reply) };
    let _ = window.tell(list(&[timed(1, Some(10), Some(10))]), 0);
    assert_eq!(window.tell(list(&[timed(1, Some(10), Some(20))]), 600), (list(&[timed(1, Some(10), Some(10))]), None));
    assert_eq!(window.tell(list(&[timed(1, Some(30), Some(30))]), 700), (list(&[timed(1, Some(30), Some(30))]), None));
}

/// 019 Overview::differs: a new turn start changes a row even if its visible busy state returned to idle in the window.
#[test]
fn a_new_turn_start_is_told_even_if_its_busy_state_has_come_back() {
    let mut window=Window::default();let mut before=row(1,false,Some(10));before.time_ms=Some(10);
    window.tell_started(list(&[before.clone()]),0,&BTreeMap::from([(1,Some(5))]));
    let mut next=before.clone();next.time_ms=Some(20);
    assert_eq!(window.tell_started(list(&[next.clone()]),600,&BTreeMap::from([(1,Some(20))])),(list(&[next]),None));
}
