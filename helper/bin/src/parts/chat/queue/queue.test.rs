//! Upstream dispatch/queue.test.rs assertions at our Worker and private-file owners.
use super::*;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = PathBuf::from(std::env::var_os("TMPDIR").expect("isolated test temp root"))
            .join(format!(
                "host-queue-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn binding(stored: bool) -> crate::chat::Binding {
    crate::chat::Binding {
        chat: 1,
        terminal: 7,
        process: api::SshProcess {
            pid: 42,
            seconds: 5,
            microseconds: 6,
            ..Default::default()
        },
        session: stored.then(|| "s-1".into()),
        transcript: None,
        directory: "/".into(),
    }
}
fn helper(root: &Directory, stored: bool) -> Queues {
    let mut queues = Queues::new(root.0.clone(), Tape::default(), "queue-test".into());
    queues
        .bind(
            "claude",
            &binding(stored),
            "tmux",
            "tmux:server:501:1:2:socket:$1:%3",
        )
        .unwrap();
    queues
}
fn add(id: &str, text: &str, stored: bool) -> Op {
    Op::Add {
        id: id.into(),
        text: text.into(),
        mode: api::ChatMode::PROMPT,
        command: false,
        binding: Bound::of(&binding(stored)),
        attachments: Vec::new(),
    }
}
fn key(stored: bool) -> Key {
    Queues::key(&binding(stored))
}
fn settle(queues: &mut Queues) {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        queues.step(0).unwrap();
        if !queues.preparing
            && queues
                .lines
                .values()
                .all(|l| !l.running && l.pending.is_empty())
        {
            break;
        }
        assert!(
            Instant::now() < until,
            "a queue store operation did not settle"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn stored(root: &Directory) -> Record {
    Record::decode(&fs::read(store::path(&root.0, "claude", "s-1")).unwrap()).unwrap()
}
fn end(queues: &mut Queues) {
    queues.close().unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        queues.step(0).unwrap();
        if queues.finished().unwrap() {
            break;
        }
        assert!(Instant::now() < until, "queue workers must join");
        std::thread::sleep(Duration::from_millis(1));
    }
}
#[test]
fn an_add_is_answered_once_the_file_holds_it() {
    let root = Directory::new();
    let mut q = helper(&root, true);
    q.change(
        &key(true),
        add("q-1", "hello", true),
        Some(Done::Reply(9, 1)),
    )
    .unwrap();
    assert!(
        q.events().is_empty(),
        "not answered before worker completion"
    );
    settle(&mut q);
    assert!(q.events().iter().any(|event|matches!(event,Event::Reply(9,1,api::Outcome::Ok(bytes)) if api::ChatQueued::decode(bytes).unwrap().id=="q-1")));
    assert_eq!(
        (stored(&root).harness.as_str(), stored(&root).items.len()),
        ("claude", 1)
    );
    assert_eq!(
        fs::metadata(store::path(&root.0, "claude", "s-1"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    end(&mut q);
}
#[test]
fn another_helper_sees_what_one_accepted() {
    let root = Directory::new();
    let (mut one, mut two) = (helper(&root, true), helper(&root, true));
    one.change(&key(true), add("q-1", "hello", true), None)
        .unwrap();
    settle(&mut one);
    two.open(&binding(true)).unwrap();
    settle(&mut two);
    assert_eq!(two.snapshot(&binding(true))[0].id, "q-1");
    assert!(
        two.events()
            .iter()
            .any(|e| matches!(e,Event::Queue(_,items) if items.len()==1))
    );
    end(&mut one);
    end(&mut two);
}
#[test]
fn concurrent_adds_from_two_helpers_both_land() {
    let root = Directory::new();
    let (mut one, mut two) = (helper(&root, true), helper(&root, true));
    one.change(&key(true), add("q-a", "one", true), Some(Done::Reply(1, 1)))
        .unwrap();
    two.change(&key(true), add("q-b", "two", true), Some(Done::Reply(2, 2)))
        .unwrap();
    settle(&mut one);
    settle(&mut two);
    let record = stored(&root);
    let mut ids = record
        .items
        .iter()
        .map(|i| i.id.as_str())
        .collect::<Vec<_>>();
    ids.sort();
    assert_eq!(ids, ["q-a", "q-b"]);
    assert_eq!(record.serial, 2);
    for q in [&mut one, &mut two] {
        assert!(
            q.events()
                .iter()
                .any(|e| matches!(e, Event::Reply(_, _, api::Outcome::Ok(_))))
        );
        end(q);
    }
}
#[test]
fn only_one_of_two_racing_helpers_claims_the_head() {
    let root = Directory::new();
    let (mut one, mut two) = (helper(&root, true), helper(&root, true));
    one.change(&key(true), add("q-1", "hello", true), None)
        .unwrap();
    settle(&mut one);
    two.open(&binding(true)).unwrap();
    settle(&mut two);
    for q in [&mut one, &mut two] {
        q.events();
        q.change(
            &key(true),
            Op::Claim {
                id: "q-1".into(),
                owner: q.me(&key(true)),
                binding: Bound::of(&binding(true)),
            },
            Some(Done::Reply(1, 7)),
        )
        .unwrap();
    }
    settle(&mut one);
    settle(&mut two);
    let wins = [&mut one, &mut two]
        .into_iter()
        .filter(|q| {
            q.events
                .iter()
                .any(|e| matches!(e, Event::Reply(_, 7, api::Outcome::Ok(_))))
        })
        .count();
    assert_eq!(wins, 1);
    assert!(stored(&root).items[0].claim == one.owner || stored(&root).items[0].claim == two.owner);
    end(&mut one);
    end(&mut two);
}
#[test]
fn a_refused_change_writes_nothing_and_answers_why() {
    let root = Directory::new();
    let mut q = helper(&root, true);
    q.change(&key(true), add("q-1", "one", true), None).unwrap();
    settle(&mut q);
    let path = store::path(&root.0, "claude", "s-1");
    let before = fs::read(&path).unwrap();
    q.events();
    q.change(
        &key(true),
        Op::Remove {
            id: "q-1".into(),
            revision: 99,
        },
        Some(Done::Reply(1, 8)),
    )
    .unwrap();
    settle(&mut q);
    assert_eq!(fs::read(path).unwrap(), before);
    assert!(q.events().iter().any(|e|matches!(e,Event::Reply(_,8,api::Outcome::Error(error)) if error.starts_with("expired:"))));
    end(&mut q);
}
#[test]
fn a_file_that_is_not_private_is_refused() {
    let root = Directory::new();
    let mut q = helper(&root, true);
    q.change(&key(true), add("q-1", "one", true), None).unwrap();
    settle(&mut q);
    let path = store::path(&root.0, "claude", "s-1");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    let before = fs::read(&path).unwrap();
    q.change(&key(true), add("q-2", "two", true), Some(Done::Reply(1, 8)))
        .unwrap();
    settle(&mut q);
    assert!(q.events().iter().any(|e|matches!(e,Event::Reply(_,8,api::Outcome::Error(error)) if error.starts_with("storage:"))));
    assert_eq!(fs::read(path).unwrap(), before);
    end(&mut q);
}
#[test]
fn a_provisional_conversation_stays_in_memory() {
    let root = Directory::new();
    let mut q = helper(&root, false);
    q.change(
        &key(false),
        add("q-1", "hello", false),
        Some(Done::Reply(1, 1)),
    )
    .unwrap();
    assert_eq!(q.snapshot(&binding(false))[0].id, "q-1");
    assert!(q.worker.is_none());
    assert_eq!(fs::read_dir(&root.0).unwrap().count(), 0);
    assert!(
        q.events()
            .iter()
            .any(|e| matches!(e, Event::Reply(_, _, api::Outcome::Ok(_))))
    );
    end(&mut q);
}
#[test]
fn operations_of_one_line_run_in_order() {
    let root = Directory::new();
    let mut q = helper(&root, true);
    for (call, op) in [
        (1, add("q-1", "one", true)),
        (2, add("q-2", "two", true)),
        (
            3,
            Op::Hold {
                held: true,
                owner: store::UNSET,
            },
        ),
    ] {
        q.change(&key(true), op, Some(Done::Reply(1, call)))
            .unwrap();
    }
    settle(&mut q);
    let calls = q
        .events()
        .iter()
        .filter_map(|e| {
            if let Event::Reply(_, call, api::Outcome::Ok(_)) = e {
                Some(*call)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(calls, [1, 2, 3]);
    let record = stored(&root);
    assert_eq!(record.hold, q.owner);
    assert_eq!(record.items.len(), 2);
    end(&mut q);
}
#[test]
fn a_leaving_client_ends_only_its_edits_and_hold() {
    let root = Directory::new();
    let mut q = helper(&root, true);
    q.change(&key(true), add("q-1", "one", true), None).unwrap();
    settle(&mut q);
    q.command(
        9,
        1,
        &binding(true),
        &api::command::Chat::QueueEditing(api::ChatQueueEditingParams {
            chat: 1,
            item: "q-1".into(),
            revision: 1,
            editing: true,
        }),
        &[],
    )
    .unwrap();
    q.command(
        9,
        2,
        &binding(true),
        &api::command::Chat::QueueHold(api::ChatQueueHoldParams {
            chat: 1,
            held: true,
        }),
        &[],
    )
    .unwrap();
    settle(&mut q);
    assert!(stored(&root).items[0].editing.is_some());
    assert!(stored(&root).hold.is_some());
    q.left(8).unwrap();
    settle(&mut q);
    assert!(stored(&root).hold.is_some());
    q.left(9).unwrap();
    assert!(
        !q.released(9),
        "the departing client waits for its stored marks to be released"
    );
    settle(&mut q);
    assert!(q.released(9));
    assert!(stored(&root).items[0].editing.is_none());
    assert!(stored(&root).hold.is_none());
    end(&mut q);
}
#[test]
fn revocation_stops_the_line_here_and_in_the_store() {
    let root = Directory::new();
    let mut q = helper(&root, true);
    q.change(&key(true), add("q-1", "one", true), None).unwrap();
    q.revoke().unwrap();
    assert!(q.lines[&key(true)].revoked);
    settle(&mut q);
    assert_eq!(stored(&root).items[0].pause, Some(api::ChatPause::STOPPED));
    end(&mut q);
}
#[test]
fn a_fresh_idle_check_is_required_and_the_next_send_awaits_the_agent() {
    let root = Directory::new();
    let mut q = helper(&root, false);
    let binding = binding(false);
    let key = Queues::key(&binding);
    q.change(&key, add("q-1", "one", false), None).unwrap();
    q.change(&key, add("q-2", "two", false), None).unwrap();
    q.events();
    q.step(0).unwrap();
    assert!(matches!(&q.events()[..],[Event::Check(_,b)] if *b==binding));
    assert!(!q.lines[&key].sending);
    q.check(10, key.clone(), binding.clone());
    let mut state = api::ChatValue {
        busy: true,
        ..Default::default()
    };
    q.reply(10, &api::Outcome::Ok(Vec::new()), &[(&binding, &state)], 0)
        .unwrap();
    assert!(!q.lines[&key].sending);
    state.busy = false;
    q.observe(&binding, Some(false));
    q.step(1).unwrap();
    q.events();
    q.check(11, key.clone(), binding.clone());
    q.reply(11, &api::Outcome::Ok(Vec::new()), &[(&binding, &state)], 1)
        .unwrap();
    let events = q.events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e,Event::Send(_,_,item,None,true) if item.id=="q-1"))
    );
    q.send(12, key.clone(), None, Some("q-1".into()));
    q.reply(
        12,
        &api::Outcome::Ok(
            api::ChatSent {
                written: true,
                ..Default::default()
            }
            .encoded(),
        ),
        &[],
        2,
    )
    .unwrap();
    q.events();
    q.step(2).unwrap();
    assert!(q.events().is_empty());
    assert_eq!(q.snapshot(&binding)[0].id, "q-2");
    q.observe(&binding, Some(true));
    q.step(3).unwrap();
    q.step(3).unwrap();
    assert!(q.events().iter().any(|e| matches!(e, Event::Check(_, _))));
    q.lines.get_mut(&key).unwrap().checking = false;
    end(&mut q);
}
/// The head is claimed and its send answered with `outcome` at `now`.
fn attempt(q: &mut Queues, id: u64, outcome: &api::Outcome, now: u64) {
    let (b, key) = (binding(false), key(false));
    let item = q.snapshot(&b)[0].id.clone();
    let op = Op::Claim { id: item.clone(), owner: store::UNSET, binding: Bound::of(&b) };
    let line = q.lines.get_mut(&key).unwrap();
    line.sending = true;
    line.waiting = true;
    q.change(&key, op, None).unwrap();
    q.send(id, key, None, Some(item));
    q.reply(id, outcome, &[], now).unwrap();
}
#[test]
fn a_waiting_item_says_why_once_its_refusal_lasts_and_tries_less_often() {
    let root = Directory::new();
    let mut q = helper(&root, false);
    let (b, key) = (binding(false), key(false));
    q.change(&key, add("q-1", "one", false), None).unwrap();
    let refused = api::Outcome::Error("terminal_draft: Clear it first.".into());
    let mut now = 0;
    let mut waits = Vec::new();
    for id in 1..=20 {
        attempt(&mut q, id, &refused, now);
        let at = q.lines[&key].retry.unwrap();
        waits.push(at - now);
        let shown = q.snapshot(&b).remove(0);
        assert_eq!(shown.paused, None, "it goes on trying");
        assert_eq!(shown.error.is_some(), id >= u64::from(TOLD), "attempt {id}");
        now = at;
        q.lines.get_mut(&key).unwrap().retry = None;
    }
    assert_eq!((waits[0], waits[5], waits[19]), (1000, 2000, 8000));
    let sent = api::ChatSent { written: true, ..Default::default() };
    attempt(&mut q, 21, &api::Outcome::Ok(sent.encoded()), now);
    assert!(q.lines[&key].refused.is_none());
    end(&mut q);
}
#[test]
fn a_refusal_that_never_passes_waits_for_an_edit_and_says_why() {
    let root = Directory::new();
    let mut q = helper(&root, false);
    q.change(&key(false), add("q-1", "one", false), None).unwrap();
    attempt(&mut q, 1, &api::Outcome::Error("invalid_input: Not this.".into()), 0);
    let shown = q.snapshot(&binding(false)).remove(0);
    assert_eq!(shown.paused, Some(api::ChatPause::NEEDS_EDIT));
    assert_eq!(shown.error.as_deref(), Some("invalid_input: Not this."));
    end(&mut q);
}
#[test]
fn a_send_the_agent_never_shows_holds_the_queue_only_for_a_while() {
    let root = Directory::new();
    let mut q = helper(&root, false);
    let (b, key) = (binding(false), key(false));
    q.change(&key, add("q-1", "/quiet", false), None).unwrap();
    q.change(&key, add("q-2", "two", false), None).unwrap();
    let sent = api::ChatSent { written: true, ..Default::default() };
    attempt(&mut q, 1, &api::Outcome::Ok(sent.encoded()), 5);
    q.lines.get_mut(&key).unwrap().sending = false;
    q.events();
    q.step(5 + ACKNOWLEDGED - 1).unwrap();
    q.step(5 + ACKNOWLEDGED - 1).unwrap();
    assert!(q.events().is_empty(), "it waits for the agent first");
    assert_eq!(q.deadline(6), Some(5 + ACKNOWLEDGED));
    for _ in 0..3 { q.step(5 + ACKNOWLEDGED).unwrap(); }
    assert!(q.events().iter().any(|e| matches!(e, Event::Check(_, bound) if *bound == b)), "then asks whether it is idle");
    assert_eq!(q.snapshot(&b)[0].id, "q-2", "the one sent is never sent again");
    q.lines.get_mut(&key).unwrap().checking = false;
    end(&mut q);
}
#[test]
fn an_uncertain_send_is_never_retried_automatically() {
    let root = Directory::new();
    let mut q = helper(&root, false);
    let b = binding(false);
    let key = key(false);
    q.change(&key, add("q-1", "one", false), None).unwrap();
    q.change(
        &key,
        Op::Claim {
            id: "q-1".into(),
            owner: store::UNSET,
            binding: Bound::of(&b),
        },
        None,
    )
    .unwrap();
    q.lines.get_mut(&key).unwrap().sending = true;
    q.send(1, key.clone(), None, Some("q-1".into()));
    q.reply(
        1,
        &api::Outcome::Ok(
            api::ChatSent {
                written: false,
                uncertain: true,
                ..Default::default()
            }
            .encoded(),
        ),
        &[],
        0,
    )
    .unwrap();
    q.events();
    q.step(100_000).unwrap();
    assert!(q.events().is_empty());
    assert_eq!(q.snapshot(&b)[0].paused, Some(api::ChatPause::UNCERTAIN));
    end(&mut q);
}
#[cfg(feature = "capture")]
#[test]
fn replay_applies_the_operation_and_checks_its_write_instead_of_replaying_a_transaction_result() {
    let root = Directory::new();
    let path = store::path(&root.0, "claude", "s-1");
    let empty = Record::new("claude", "s-1", "tmux", "terminal");
    let tape = Tape::record();
    let first = disk::change(
        &tape,
        "store",
        path.clone(),
        empty.clone(),
        add("q-1", "original", true),
    );
    assert!(first.0.is_ok());
    let rows = tape.take();
    let replay = Tape::replay(rows.iter().cloned().map(|r| (0, r)).collect());
    let same = disk::change(
        &replay,
        "store",
        path.clone(),
        empty.clone(),
        add("q-1", "original", true),
    );
    assert_eq!(same, first);
    replay.finish().unwrap();
    let replay = Tape::replay(rows.into_iter().map(|r| (0, r)).collect());
    let changed = disk::change(&replay, "store", path, empty, add("q-1", "CHANGED", true));
    assert!(
        changed.0.is_err(),
        "the changed pure operation must ask for different write bytes"
    );
    assert!(replay.finish().is_err());
}

#[test]
fn send_now_does_not_remove_an_item_while_an_input_is_still_in_flight() {
    let root = Directory::new();
    let mut q = helper(&root, false);
    let b = binding(false);
    q.change(&key(false), add("q-1", "one", false), None)
        .unwrap();
    q.direct(10, &b, true).unwrap();
    let error = q
        .command(
            9,
            11,
            &b,
            &api::command::Chat::QueueSend(api::ChatQueueSendParams {
                chat: 1,
                item: "q-1".into(),
                revision: 1,
                mode: api::ChatMode::PROMPT,
            }),
            &[],
        )
        .unwrap_err();
    assert!(error.to_string().starts_with("busy:"));
    assert_eq!(q.snapshot(&b)[0].id, "q-1");
    q.reply(10, &api::Outcome::Error("nothing written".into()), &[], 0)
        .unwrap();
    end(&mut q);
}

/// Merely discovering a chat does not give its host queue any drain work. Once a message exists, the queue wakes
/// the reactor to deliver it, even when no input or transport packet arrives.
#[test]
fn a_chat_without_a_queue_record_does_not_schedule_a_drain() {
    let root = Directory::new();
    let mut q = helper(&root, false);
    q.observe(&binding(false), Some(false));
    assert_eq!(q.deadline(1000), None);
    assert!(q.events().is_empty());

    q.change(&key(false), add("q-1", "hello", false), None).unwrap();
    assert_eq!(q.snapshot(&binding(false)).len(), 1);
    assert_eq!(q.deadline(1000), Some(1000), "a queued message still wakes its drain");
    end(&mut q);
}

/// What a recording helper's queue keeps on its tape (its store's directory, the process that owns it, its random
/// tokens, its file reads and writes) is what the capture writer takes: every row reads as its record shape says
/// (captures records.rs `validate`), or the writer refuses it and the whole capture is invalid ("reactor observation
/// failed": the chat-agent tests that queue a prompt were never stored).
#[cfg(feature = "capture")]
#[test]
fn a_recorded_queues_tape_rows_are_ones_a_capture_takes() {
    let root = Directory::new();
    let tape = Tape::record();
    let mut q = Queues::new(root.0.clone(), tape.clone(), "chat/5/queue".into());
    q.bind("claude", &binding(true), "tmux", "tmux:server:501:1:2:socket:$1:%3").unwrap();
    q.change(&key(true), add("q-1", "hello", true), Some(Done::Reply(9, 1))).unwrap();
    settle(&mut q);
    end(&mut q);
    let rows = tape.take();
    assert!(rows.iter().any(|row| row.op == "random"), "the queue took a random token");
    let refused = rows.iter().filter_map(|row| captures::records::validate(&row.section, &row.op, &row.args, &row.output, row.error.is_some()).err()
        .map(|error| format!("{} {}: {error}", row.section, row.op))).collect::<Vec<_>>();
    assert_eq!(refused, Vec::<String>::new());
}

/// More conversations than the worker holds jobs (256), each with an operation at once (a change of the store
/// reads every line): the ones past its room wait for a later pass, and none ends the queue's step (whose error ended the
/// helper and every terminal). A line whose chat this helper no longer has goes once it is idle.
#[test]
fn more_lines_than_the_worker_holds_wait_their_turn_and_ended_chats_retire() {
    let root = Directory::new();
    let mut queues = Queues::new(root.0.clone(), Tape::default(), "queue-test".into());
    let many = 300u32;
    let bound = |chat: u32| crate::chat::Binding { chat, session: Some(format!("s-{chat}")), ..binding(true) };
    for chat in 0..many { queues.bind("claude", &bound(chat), "tmux", &format!("tmux:server:501:1:2:socket:$1:%{chat}")).unwrap(); }
    for chat in 0..many { queues.open(&bound(chat)).unwrap(); }
    settle(&mut queues);
    for chat in 0..many { queues.change(&Queues::key(&bound(chat)), add(&format!("q-{chat}"), "hello", true), Some(Done::Reply(9, u64::from(chat)))).unwrap(); }
    settle(&mut queues);
    let answered = queues.events().into_iter().filter(|event| matches!(event, Event::Reply(9, _, api::Outcome::Ok(_)))).count();
    assert_eq!(answered, many as usize, "every line's operation ran");
    queues.retire(|chat| chat < 10);
    assert_eq!(queues.lines.len(), 10, "the lines of chats that ended went");
    end(&mut queues);
}
