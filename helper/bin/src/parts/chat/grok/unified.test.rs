//! Records as Grok Build 2.0.31 keeps them, with the fields read here and fictional words.
use super::*;
use super::super::transcript;
use messages::api::ChatKind as Kind;

const SESSION: &str = "78c8d92a-58a9-42b0-8c5f-d09b9c75b790";

fn varint(out: &mut Vec<u8>, mut value: u64) {
    while value > 127 { out.push(value as u8 | 128); value >>= 7; }
    out.push(value as u8);
}
fn n(number: u64, value: u64) -> Vec<u8> { let mut out = Vec::new(); varint(&mut out, number << 3); varint(&mut out, value); out }
fn b(number: u64, value: impl AsRef<[u8]>) -> Vec<u8> {
    let (mut out, value) = (Vec::new(), value.as_ref());
    varint(&mut out, number << 3 | 2); varint(&mut out, value.len() as u64); out.extend(value); out
}

/// A conversation being written: its records by name.
#[derive(Default)]
struct Kept { blobs: BTreeMap<String, Vec<u8>>, messages: Vec<[u8; 32]>, turns: Vec<Vec<u8>>, extra: Vec<u8> }
impl Kept {
    fn put(&mut self, bytes: impl AsRef<[u8]>) -> [u8; 32] {
        let hash = messages::sha256::hash(bytes.as_ref());
        self.blobs.insert(hex(&hash), bytes.as_ref().to_vec());
        hash
    }
    fn said(&mut self, text: &str) { let hash = self.put(text); self.messages.push(hash); }
    fn user(&mut self, text: &str, at: u64, more: Vec<u8>) -> Vec<u8> {
        let hash = self.put([b(1, text), b(2, "m1"), n(25, at), more].concat());
        b(1, hash)
    }
    fn step(&mut self, step: Vec<u8>) -> Vec<u8> { let hash = self.put(step); b(2, hash) }
    /// The newest turn as it stands: its fields, and how it ended.
    fn turn(&mut self, place: usize, parts: &[Vec<u8>], result: Vec<u8>) {
        let whole = b(1, [parts.concat(), result].concat());
        self.turns.truncate(place);
        self.turns.push(whole);
    }
    fn render(&mut self, memo: &mut Memo) -> (String, Facts) {
        let turns = self.turns.clone().into_iter().map(|turn| b(8, self.put(turn))).collect::<Vec<_>>().concat();
        let root = [self.messages.iter().flat_map(|hash| b(1, hash)).collect::<Vec<_>>(), turns, self.extra.clone()].concat();
        let get = |name: &str| self.blobs.get(name).cloned().ok_or_else(|| invalid("a record is missing"));
        let (log, facts) = Reading { session: SESSION, get: &get, stop: &AtomicBool::new(false) }.log(&root, memo).unwrap();
        (String::from_utf8(log).unwrap(), facts)
    }
}
fn reply(text: &str, at: u64) -> Vec<u8> { b(1, [b(1, text), n(2, at - 1), n(3, at)].concat()) }
fn thought(text: &str, at: u64) -> Vec<u8> { b(3, [b(1, text), n(3, at)].concat()) }
fn tool(kind: u64, body: Vec<u8>, id: &str, ended: Option<u64>) -> Vec<u8> {
    b(2, [b(kind, body), b(57, id), n(59, 1), ended.map(|at| n(60, at)).unwrap_or_default()].concat())
}
fn over(outcome: u64, at: u64) -> Vec<u8> { b(17, [n(2, outcome), n(3, 1), n(4, at)].concat()) }
fn call(id: &str, name: &str, args: &str) -> String { format!(r#"{{"type":"tool-call","toolCallId":"{id}","toolName":"{name}","args":{args}}}"#) }
fn asked(calls: &[String]) -> String { format!(r#"{{"role":"assistant","content":[{}]}}"#, calls.join(",")) }
fn told(id: &str, name: &str, result: &str) -> String { format!(r#"{{"role":"tool","content":[{{"type":"tool-result","toolCallId":"{id}","toolName":"{name}","result":"{result}"}}]}}"#) }

fn rows(log: &str) -> (Vec<String>, crate::chat::Parsed) {
    let mut at = 0u64;
    let lines = log.split_inclusive('\n').map(|line| { let from = at; at += line.len() as u64; (from, line.as_bytes()) }).collect::<Vec<_>>();
    let parsed = transcript::read(lines.into_iter(), None, &AtomicBool::new(false)).unwrap();
    let rows = parsed.items.iter().map(|(_, item)| {
        let record = &item.record;
        match record.kind {
            Kind::TURN_STARTED => "[".into(),
            Kind::TURN_ENDED => "]".into(),
            Kind::USER => format!("> {}", record.text),
            Kind::ASSISTANT => record.text.clone(),
            Kind::REASONING => format!("({})", record.text),
            Kind::NOTICE => format!("! {}{}", if record.title.is_empty() { String::new() } else { format!("{}: ", record.title) }, record.text),
            _ => format!("{}: {} -> {:?} {:?}", record.tool.as_ref().map_or("", |tool| tool.title.as_str()), record.tool.as_ref().map_or("", |tool| tool.summary.as_str()), item.output, record.exit_code),
        }
    }).collect();
    (rows, parsed)
}

/// Two calls side by side, their state at each step: every log goes on from the one before.
#[test]
fn a_turn_grows_only_at_its_end() {
    let (mut kept, mut memo, mut logs) = (Kept::default(), Memo::default(), Vec::new());
    let user = kept.user("run both", 1_798_810_863_553, Vec::new());
    kept.turn(0, std::slice::from_ref(&user), Vec::new());
    logs.push(kept.render(&mut memo).0);
    let calls = [call("c1", "Shell", r#"{"command":"make one","description":"Make one"}"#), call("c2", "Shell", r#"{"command":"make two"}"#)];
    let text = kept.step(reply("Both, then.", 1_798_810_863_570));
    kept.turn(0, &[user.clone(), text.clone()], Vec::new());
    kept.extra = b(4, asked(&calls));
    logs.push(kept.render(&mut memo).0);
    assert_eq!(rows(&logs[1]).0, ["[", "> run both", "Both, then.", "Shell: Make one -> \"\" None", "Shell: make two -> \"\" None"]);
    assert!(rows(&logs[1]).1.value.busy);
    kept.extra.clear();
    for message in [asked(&calls), told("c1", "Shell", "exit: 0\\nfirst\\n"), told("c2", "Shell", "exit: 2\\nsecond\\n")] { kept.said(&message); }
    let steps = ["c1", "c2"].map(|id| kept.step(tool(1, [b(1, b(1, "make")), b(2, b(1, "x"))].concat(), id, Some(1_798_810_867_000))));
    let last = kept.step(reply("Done.", 1_798_810_867_398));
    let all = [vec![user, text], steps.to_vec(), vec![last]].concat();
    kept.turn(0, &all, Vec::new());
    logs.push(kept.render(&mut memo).0);
    let whole = [all, vec![over(2, 1_798_810_867_401)]].concat();
    kept.turn(0, &whole, Vec::new());
    logs.push(kept.render(&mut memo).0);
    for pair in logs.windows(2) { assert!(pair[1].starts_with(&pair[0]) && pair[1].len() > pair[0].len(), "{}\n{}", pair[0], pair[1]); }
    let (shown, parsed) = rows(&logs[3]);
    assert_eq!(shown, ["[", "> run both", "Both, then.", "Shell: Make one -> \"first\" Some(0)", "Shell: make two -> \"second\" Some(2)", "Done.", "]"]);
    assert_eq!((parsed.value.busy, parsed.items[1].1.record.time_ms), (false, Some(1_798_810_863_553)));
    // The same again from nothing, and with what was kept.
    assert_eq!(kept.render(&mut Memo::default()).0, logs[3]);
    kept.blobs.clear();
    assert_eq!(kept.render(&mut memo).0, logs[3], "a turn that ended is not read again");
}

#[test]
fn turns_end_as_they_did() {
    let (mut kept, mut memo) = (Kept::default(), Memo::default());
    let stopped = kept.user("slow", 5, Vec::new());
    let part = kept.step(reply("tick 1", 9));
    kept.turn(0, &[stopped, part, over(4, 10)], b(1000, b(5, [n(2, 2), b(3, "cancelled from grok TUI")].concat())));
    let failed = kept.user("error", 20, Vec::new());
    kept.turn(1, &[failed], b(1000, b(5, [n(2, 3), b(3, "API error (status 400 Bad Request)"), n(9, 21)].concat())));
    let thinking = kept.user("think", 30, Vec::new());
    let (one, two) = (kept.step(thought("Looking.", 31)), kept.step(reply("First.", 32)));
    let three = kept.step(reply("Second.", 33));
    kept.turn(2, &[thinking, one, two, three, over(2, 34)], Vec::new());
    assert_eq!(rows(&kept.render(&mut memo).0).0, ["[", "> slow", "tick 1", "]", "[", "> error", "! Error: API error (status 400 Bad Request)", "]",
        "[", "> think", "(Looking.)", "First.", "Second.", "]"]);
    // A rewind takes turns away: another log, which does not go on from this one.
    kept.turns.truncate(1);
    assert_eq!(rows(&kept.render(&mut memo).0).0, ["[", "> slow", "tick 1", "]"]);
    assert_eq!(memo.turns.len(), 1);
}

#[test]
fn what_grok_begins_by_itself_says_why() {
    let (mut kept, mut memo) = (Kept::default(), Memo::default());
    let first = kept.user("watch it", 1, Vec::new());
    kept.said(&asked(&[call("c1", "Shell", r#"{"command":"sleep 90","description":"Wait"}"#)]));
    kept.said(&told("c1", "Shell", "Background command started successfully.\\nShell ID: 7"));
    let step = kept.step(tool(1, [b(1, b(1, "sleep 90")), b(2, b(3, "x"))].concat(), "c1", Some(1_798_810_665_000)));
    kept.turn(0, &[first, step, over(2, 3)], Vec::new());
    let (shown, parsed) = rows(&kept.render(&mut memo).0);
    assert_eq!(shown[2], "Shell: Wait -> \"Background command started successfully.\\nShell ID: 7\" None");
    assert_eq!(parsed.value.shells.iter().map(|task| (task.id.as_str(), task.name.as_deref(), task.command.as_deref(), task.started_ms)).collect::<Vec<_>>(),
        [("c1", Some("Wait"), Some("sleep 90"), Some(1_798_810_665_000))]);
    let woken = kept.user("<system-reminder>\nBackground task \"7\" completed (exit code: 0).", 4, [n(5, 1), b(15, [b(1, "Wait"), b(2, "7"), b(8, "c1")].concat())].concat());
    kept.turn(1, &[woken, over(2, 5)], Vec::new());
    let goal = kept.user("<system_notification source=\"goal\">\nContinue.\n\n<objective>\nTidy the\nnotes\n</objective>\n\nMore.", 6, n(5, 1));
    kept.turn(2, &[goal, over(2, 7)], Vec::new());
    let plan = kept.put([b(1, "Harbour plan\n\nImplement the plan as specified."), b(2, "plan-build-b3cf")].concat());
    kept.turn(3, &[b(1, plan), over(2, 9)], Vec::new());
    kept.extra = [b(32, [b(3, "Tidy the\nnotes"), n(4, 1), n(6, 3906)].concat()), b(5, [n(1, 180), n(2, 200_000)].concat())].concat();
    let (log, facts) = kept.render(&mut memo);
    let (shown, parsed) = rows(&log);
    assert_eq!(shown[4..], ["[", "! Background command \"Wait\" completed (exit code 0)", "]", "[", "! Working on the goal: Tidy the notes", "]", "[", "! Building the plan", "]"]);
    assert!(parsed.value.shells.is_empty());
    let goal = facts.goal.unwrap();
    assert_eq!((goal.objective.as_str(), goal.seconds), ("Tidy the notes", Some(3)));
    assert_eq!(facts.usage.map(|usage| (usage.last, usage.window)), Some((Some(180), Some(200_000))));
}

#[test]
fn a_subagent_runs_until_its_call_ends() {
    let (mut kept, mut memo) = (Kept::default(), Memo::default());
    let user = kept.user("ask one", 1, Vec::new());
    kept.turn(0, std::slice::from_ref(&user), Vec::new());
    let made = asked(&[call("c1", "Task", r#"{"description":"Look around","prompt":"Go","subagent_type":"explore"}"#)]);
    kept.extra = b(4, &made);
    let running = rows(&kept.render(&mut memo).0).1;
    assert_eq!(running.value.subagents.iter().map(|agent| (agent.id.as_str(), agent.kind.as_str(), agent.name.as_deref())).collect::<Vec<_>>(), [("c1", "explore", Some("Look around"))]);
    kept.extra.clear();
    kept.said(&made);
    kept.said(&told("c1", "Task", "A harbour."));
    let step = kept.step(tool(19, [b(1, b(1, "x")), b(2, b(1, "x"))].concat(), "c1", Some(2)));
    kept.turn(0, &[user, step, over(2, 3)], Vec::new());
    let (shown, done) = rows(&kept.render(&mut memo).0);
    assert!(done.value.subagents.is_empty() && shown[2].ends_with("-> \"A harbour.\" None"), "{shown:?}");
}

/// After a compaction the model's messages no longer have a call's input.
#[test]
fn a_call_is_read_from_its_own_record_when_the_messages_lost_it() {
    let mut kept = Kept::default();
    let user = kept.user("old", 1, Vec::new());
    let shell = b(1, [b(1, "make test"), b(15, "Run the tests")].concat());
    let steps = [kept.step(tool(1, [shell, b(2, b(1, "x"))].concat(), "c1", Some(2))), kept.step(tool(8, [b(1, b(1, "/work/notes.txt")), b(2, b(2, "gone"))].concat(), "c2", Some(3))),
        kept.step(tool(77, b(1, "?"), "c3", Some(4)))];
    kept.turn(0, &[vec![user], steps.to_vec(), vec![over(2, 5)]].concat(), Vec::new());
    assert_eq!(rows(&kept.render(&mut Memo::default()).0).0, ["[", "> old", "Shell: Run the tests -> \"\" None", "Read: notes.txt -> \"\" Some(1)", "Tool:  -> \"\" None", "]"]);
}

#[test]
fn a_message_taken_into_a_turn_goes_on_with_it() {
    let mut kept = Kept::default();
    let first = kept.user("begin", 1, Vec::new());
    kept.turn(0, &[first], Vec::new());
    let taken = kept.user("The user sent a message while you were working:\n<user_query>\nand the sky\n</user_query>\nIf the user is asking, answer.", 2, Vec::new());
    let step = kept.step(reply("Blue.", 3));
    kept.turn(1, &[taken, step, over(2, 4)], Vec::new());
    assert_eq!(rows(&kept.render(&mut Memo::default()).0).0, ["[", "> begin", "> and the sky", "Blue.", "]"]);
}

#[test]
fn bytes_that_are_no_record_are_nothing() {
    for bytes in [&b"\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff"[..], b"\x0a\x7fshort", b"\x0b", b""] {
        assert!(Record::read(bytes).0.is_empty());
    }
    let mut kept = Kept::default();
    kept.turns.push([b(1, "not a record"), b"\xff\xff".to_vec()].concat());
    assert!(rows(&kept.render(&mut Memo::default()).0).0.len() < 3);
}
