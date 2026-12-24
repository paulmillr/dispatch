//! Upstream aa2ec15 helper/core/src/helper/pacing.test.rs, on our messages: the chat list (agent.changed), chat values
//! of an object marked background (chat.records / chat.state), a link's results and other notifications.
use super::*;
use messages::api::{self, EnvelopeNotify, EnvelopeResult, Outcome, notify};

const LIST: u32 = 3;
const CHAT: u32 = 5;

fn packet(value: notify::Chat) -> Envelope {
    let value = api::Notify::Chat(value);
    let (part, notify) = value.id();
    Envelope::Notify(EnvelopeNotify { route: 0, part, notify, data: value.encoded() })
}
/// A list of one chat (9), its row's busy/attention as given, its preview `text`.
fn list(object: u32, busy: bool, attention: Option<&str>, text: &str) -> Envelope {
    let row = api::ChatRow { chat: 9, busy, attention: attention.map(str::to_owned), preview: Some(text.into()), ..Default::default() };
    packet(notify::Chat::List(api::ChatListState { object, version: 1, list: Some(api::ChatList { chats: vec![row] }) }))
}
fn listing(object: u32, title: &str) -> Envelope {
    let value = api::ChatValue { title: Some(title.into()), ..Default::default() };
    packet(notify::Chat::Listing(api::ChatListingState { object, version: 1, listing: Some(api::ChatListing { value, ..Default::default() }) }))
}
fn records(object: u32, version: u64) -> Envelope {
    packet(notify::Chat::Records(api::ChatRecordsState { object, version, records: Some(Default::default()) }))
}
fn result(call: u64) -> Envelope {
    Envelope::Result(EnvelopeResult { route: 0, call, outcome: Outcome::Ok(Vec::new()) })
}
/// A link with pacing on (15 s), as `chat.pace {ms: 15000}` turns it on.
fn paced() -> Pacing {
    let mut pacing = Pacing::default();
    assert!(pacing.pass(0, false, vec![Pace::Interval(15_000)], Vec::new()).is_empty());
    pacing
}

#[test]
fn without_pacing_nothing_is_held() {
    let mut pacing = Pacing::default();
    let out = vec![list(LIST, false, None, "a"), list(LIST, false, None, "b")];
    assert_eq!(pacing.pass(0, false, Vec::new(), out.clone()), out);
    assert!(!pacing.holding());
}

/// An agent's activity (busy and attention as told) waits, and goes before the next envelope the link sends anyway.
#[test]
fn activity_waits_and_goes_before_the_next_envelope_in_order() {
    let mut pacing = paced();
    assert!(pacing.pass(1, false, Vec::new(), vec![list(LIST, false, None, "first")]).is_empty(), "an idle row first told waits");
    assert!(pacing.holding());
    assert_eq!(pacing.pass(2, false, Vec::new(), vec![result(7)]), vec![list(LIST, false, None, "first"), result(7)]);
    assert!(!pacing.holding());
}

#[test]
fn a_later_list_of_the_same_object_supersedes_the_held_one() {
    let mut pacing = paced();
    pacing.pass(1, false, Vec::new(), vec![list(LIST, false, None, "a")]);
    pacing.pass(2, false, Vec::new(), vec![list(LIST + 1, false, None, "other")]);
    pacing.pass(3, false, Vec::new(), vec![list(LIST, false, None, "b")]);
    assert_eq!(pacing.pass(4, false, Vec::new(), vec![result(1)]), vec![list(LIST + 1, false, None, "other"), list(LIST, false, None, "b"), result(1)]);
}

/// A turn starting or ending, or an agent asking, goes at once, and the snapshot it supersedes no more.
#[test]
fn busy_and_attention_changes_go_at_once_and_drop_what_they_supersede() {
    let mut pacing = paced();
    pacing.pass(1, false, Vec::new(), vec![list(LIST, false, None, "a")]);
    assert_eq!(pacing.pass(2, false, Vec::new(), vec![list(LIST, true, None, "b")]), vec![list(LIST, true, None, "b")], "idle to busy: a turn started");
    assert!(!pacing.holding());
    assert!(pacing.pass(3, false, Vec::new(), vec![list(LIST, true, None, "c")]).is_empty());
    let asks = list(LIST, true, Some("Claude needs permission in Terminal."), "c");
    assert_eq!(pacing.pass(4, false, Vec::new(), vec![asks.clone()]), vec![asks]);
    assert_eq!(pacing.pass(5, false, Vec::new(), vec![list(LIST, false, None, "d")]), vec![list(LIST, false, None, "d")], "busy to idle: the turn ended");
}

#[test]
fn a_list_compares_with_what_its_own_object_was_told() {
    let mut pacing = paced();
    assert_eq!(pacing.pass(1, false, Vec::new(), vec![list(LIST, true, None, "a")]), vec![list(LIST, true, None, "a")]);
    assert_eq!(pacing.pass(2, false, Vec::new(), vec![list(4, true, None, "a")]), vec![list(4, true, None, "a")], "another object was never told it");
}

/// A chat marked background has its values wait, only the latest of each kept; back in front they go at once.
#[test]
fn background_chats_wait_and_keep_their_latest() {
    let mut pacing = paced();
    assert_eq!(pacing.pass(1, false, Vec::new(), vec![records(CHAT, 1)]), vec![records(CHAT, 1)], "not marked: at once");
    assert!(pacing.pass(2, false, vec![Pace::Background(CHAT, true)], vec![records(CHAT, 2), listing(CHAT, "x")]).is_empty());
    assert!(pacing.pass(3, false, Vec::new(), vec![records(CHAT, 3), listing(CHAT, "y")]).is_empty());
    assert_eq!(pacing.pass(4, true, Vec::new(), Vec::new()), vec![records(CHAT, 3), listing(CHAT, "y")], "the link's next frame takes them");
    assert_eq!(pacing.pass(5, false, vec![Pace::Background(CHAT, false)], vec![records(CHAT, 4)]), vec![records(CHAT, 4)], "back in front");
}

#[test]
fn an_ended_object_takes_what_was_held_for_it() {
    let mut pacing = paced();
    pacing.pass(1, false, vec![Pace::Background(CHAT, true)], vec![records(CHAT, 2)]);
    pacing.pass(2, false, Vec::new(), vec![list(LIST, false, None, "a")]);
    assert_eq!(pacing.pass(3, false, vec![Pace::Ended(CHAT)], vec![result(2)]), vec![list(LIST, false, None, "a"), result(2)]);
    assert_eq!(pacing.pass(4, false, Vec::new(), vec![records(CHAT, 3)]), vec![records(CHAT, 3)], "its mark went with it");
}

#[test]
fn turning_pacing_off_sends_what_is_held() {
    let mut pacing = paced();
    pacing.pass(1, false, Vec::new(), vec![list(LIST, false, None, "a")]);
    assert_eq!(pacing.pass(2, false, vec![Pace::Interval(0)], Vec::new()), vec![list(LIST, false, None, "a")]);
    assert_eq!(pacing.pass(3, false, Vec::new(), vec![list(LIST, false, None, "b")]), vec![list(LIST, false, None, "b")], "off: nothing held");
}

#[test]
fn held_values_go_at_their_deadline() {
    let mut pacing = paced();
    assert_eq!(pacing.deadline(), None, "nothing held");
    pacing.pass(1_000, false, Vec::new(), vec![list(LIST, false, None, "a")]);
    assert_eq!(pacing.deadline(), Some(16_000), "the interval from the first held");
    pacing.pass(2_000, false, Vec::new(), vec![list(LIST, false, None, "b")]);
    assert_eq!(pacing.deadline(), Some(16_000));
    assert!(pacing.pass(15_999, false, Vec::new(), Vec::new()).is_empty());
    assert_eq!(pacing.pass(16_000, false, Vec::new(), Vec::new()), vec![list(LIST, false, None, "b")]);
    assert_eq!(pacing.deadline(), None);
    pacing.pass(17_000, false, vec![Pace::Interval(1_000)], vec![list(LIST, false, None, "c")]);
    assert_eq!(pacing.deadline(), Some(18_000), "a shorter interval: an earlier deadline");
}

#[test]
fn a_large_backlog_goes_at_once() {
    let mut pacing = paced();
    pacing.pass(1, false, vec![Pace::Background(CHAT, true)], Vec::new());
    let big = |title: &str| listing(CHAT, &(title.to_owned() + &"x".repeat(LIMIT)));
    assert_eq!(pacing.pass(2, false, Vec::new(), vec![big("a")]), vec![big("a")]);
    assert!(!pacing.holding());
}

/// Results, other parts' notifications, a gone value and UDP state pieces are never held, even of a background chat.
#[test]
fn results_and_other_notifications_are_never_held() {
    let mut pacing = paced();
    pacing.pass(1, false, vec![Pace::Background(CHAT, true)], Vec::new());
    let gone = packet(notify::Chat::Records(api::ChatRecordsState { object: CHAT, version: 9, records: None }));
    let root = packet(notify::Chat::Root(api::StateRoot { object: CHAT, ..Default::default() }));
    let text = packet(notify::Chat::Text(api::ChatTextState { object: CHAT, version: 1, text: Some("out".into()) }));
    let out = vec![result(1), gone, root, text];
    assert_eq!(pacing.pass(2, false, Vec::new(), out.clone()), out);
    assert!(!pacing.holding());
}
