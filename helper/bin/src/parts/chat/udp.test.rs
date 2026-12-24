use super::*;
use crate::surface::Peer;
use messages::api::{Envelope, EnvelopeCall, EnvelopeNotify, notify};
use state::link::{Link as Network, Rng};
use std::os::unix::ffi::OsStrExt;

/// A real recorded transcript's records (fixtures/chat/archive.jsonl, a Claude conversation), as the transcript reader
/// pages them: enough to span several state chunks.
fn output() -> Vec<chat::Item> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!("dispatch-chat-udp-{}-archive-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("transcript.jsonl");
    std::fs::copy(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/chat/archive.jsonl"), &path).unwrap();
    let source = std::sync::Arc::new(crate::parts::files::source::Native::default());
    let mut manager = transcript::Manager::new(source, root.join("attachments"), Default::default(), "transcripts".into());
    let key = api::ChatKeyTranscript { key: "claude".into(), path: path.as_os_str().as_bytes().to_vec(), session: "00000000-0000-4000-8000-000000000101".into(), earlier: None, child: api::ChatChild::Listing };
    manager.open(&key).unwrap();
    let items = loop {
        let pages = manager.step(0).unwrap();
        if let Some((_, _, _, page)) = pages.into_iter().next() { break page.items.into_iter().map(|(_, item)| item).collect::<Vec<chat::Item>>() }
        std::thread::yield_now();
    };
    let _ = std::fs::remove_dir_all(&root);
    assert!(items.iter().map(|item| item.record.encoded().len()).sum::<usize>() > state::CHUNK * 2, "the recorded transcript spans chunks");
    items
}

/// A chat part of a fixture helper whose backend has listed its chats (none here): the chat list has a value to publish
/// (Chat::value: a list is made once the backend listed).
fn part() -> Chat { let part = Chat::new(crate::parts::helper::Helper::fixture(false)); part.backend.borrow_mut().listed = true; part }

/// `items` as chat 7's records, opened as object 4 (chat.open of its open records): its key and records.
fn set(part: &mut Chat, items: &[chat::Item]) -> (ChatKey, api::ChatRecords) {
    let key = ChatKey::Open(api::ChatKeyOpen { chat: 7 });
    let records = {
        let mut backend = part.backend.borrow_mut();
        if !backend.live.contains_key(&7) {
            let binding = crate::chat::Binding { chat: 7, terminal: 0, process: api::SshProcess { pid: 7, ..Default::default() }, session: None, transcript: None, directory: "/".into() };
            backend.receive(crate::chat::Event::Bound { binding, value: api::ChatValue::default() });
            backend.flush();
        }
        // As a build sets them: the sender's states, and the stamp that says they changed.
        backend.stamps += 1;
        let stamp = backend.stamps;
        let live = backend.live.get_mut(&7).unwrap();
        let value = live.value.clone();
        live.sender.set(&[], items, &value);
        live.stamp = stamp;
        api::ChatRecords::decode(&live.sender.state(&Child::Open).unwrap().bytes()).unwrap()
    };
    part.opened.entry(4).or_insert_with(|| Opened { key: key.clone(), version: 0, sent: None, window: Default::default(), due: None, made: None, paced: None });
    (key, records)
}

fn open(key: ChatKey) -> Envelope {
    Envelope::Call(EnvelopeCall { route: 0, call: 1, part: PART, command: commands::ChatOpen::ID,
        params: api::ChatOpenParams { object: 4, key }.encoded() })
}

fn whole(value: notify::Chat) -> Envelope {
    let value = api::Notify::Chat(value);
    let (part, notify) = value.id();
    Envelope::Notify(EnvelopeNotify { route: 0, part, notify, data: value.encoded() })
}

/// Archive children use the same typed carrier and key validation as live children.
#[test]
fn archived_children_rebuild_whole_udp_values() {
    let items = output();
    let mut chat = chat::Chat::default();
    chat.set(&items, &[], &api::ChatValue::default());
    let listing = api::ChatListing::decode(&chat.state(&Child::Top).unwrap().bytes()).unwrap();
    let mut values = vec![
        (api::ChatChild::Listing, api::ChatUpdate::Listing(api::ChatListingState { object: 4, version: 1, listing: Some(listing.clone()) })),
        (api::ChatChild::Open, api::ChatUpdate::Records(api::ChatRecordsState { object: 4, version: 1, records: Some(api::ChatRecords::decode(&chat.state(&Child::Open).unwrap().bytes()).unwrap()) })),
    ];
    for index in 0..listing.blocks.len() {
        let chat::Value::Records(records) = chat::value(&Child::Block(index), chat.state(&Child::Block(index)).unwrap()).unwrap() else { unreachable!() };
        values.push((api::ChatChild::Block(api::ChatChildBlock { index: index as u32 }), api::ChatUpdate::Records(api::ChatRecordsState { object: 4, version: 1, records: Some(records) })));
    }
    for item in &items {
        if !item.output.is_empty() {
            values.push((api::ChatChild::Output(api::ChatChildOutput { record: item.record.id.clone() }), api::ChatUpdate::Text(api::ChatTextState { object: 4, version: 1, text: Some(item.output.clone()) })));
        }
        for (document, text) in item.diffs.iter().enumerate() {
            values.push((api::ChatChild::Diff(api::ChatChildDiff { record: item.record.id.clone(), document: document as u32 }), api::ChatUpdate::Text(api::ChatTextState { object: 4, version: 1, text: Some(text.clone()) })));
        }
    }
    assert!(values.len() > 2, "the captured snapshot includes sealed or text children");
    for (child, expected) in values {
        let key = ChatKey::Transcript(api::ChatKeyTranscript { key: "opaque".into(), path: vec![0xff], session: "session".into(), earlier: Some("cursor".into()), child });
        let (mut sender, mut parent) = (udp::Udp::default(), udp::Udp::default());
        assert!(parent.relay(&open(key.clone())));
        let mut received = Vec::new();
        for piece in sender.send(4, key, expected.clone(), 0) {
            received.extend(parent.receive(0, udp::carried(piece).unwrap()));
        }
        assert_eq!(received, vec![expected]);
    }
}

/// Two adjacent parts, with route zero naming the other end. The driver delivers the parent's public route-zero
/// recovery calls directly, as the surface delivers Out::call on a host route in the real helper.
#[test]
fn lost_chat_values_recover_by_sender_deadlines_and_arrival_replies() {
    let item = output();
    for seed in 0..6 {
        let mut sender = part();
        let mut parent = part();
        let mut down = Out::default();
        down.peer = Peer::Udp;
        down.test_open_room();
        let mut up = Out::default();
        let (key, records) = set(&mut sender, &item);
        parent.relay(open(key), 0, &mut up);
        sender.changed(0, &mut down);
        assert!(down.envelopes.len() > 2, "UDP splits a large value");
        assert!(down.envelopes.iter().all(|e| matches!(e, Envelope::Notify(n) if (5..=8).contains(&n.notify))), "only chat state pieces go over UDP");
        let first = std::mem::take(&mut down.envelopes);
        let odds = [0, 20, 40][seed as usize % 3];
        let link = Network { loss: odds, double: odds, delay: odds, spoil: 0 };
        let (mut rng, mut late_down, mut late_up, mut values) = (Rng(seed), Vec::new(), Vec::new(), Vec::new());
        if seed != 0 { down.envelopes = first; } // Seed zero loses the entire initial send.
        for round in 0..1000 {
            let now = round * 1000;
            sender.step(now, &[], &mut down).unwrap();
            for envelope in link.carry(&mut rng, std::mem::take(&mut down.envelopes), &mut late_down, |_, _| {}) {
                values.extend(parent.heard(0, envelope, now, &mut up));
            }
            for envelope in link.carry(&mut rng, std::mem::take(&mut up.envelopes), &mut late_up, |_, _| {}) {
                let Envelope::Call(call) = envelope else { panic!("arrival replies are calls") };
                assert_eq!(call.part, PART);
                sender.call(call.call, call.command, &call.params, now, &mut down);
            }
            if !values.is_empty() && sender.deadline(now).is_none() { break }
        }
        assert_eq!(values, vec![whole(notify::Chat::Records(api::ChatRecordsState { object: 4, version: 1, records: Some(records) }))], "seed {seed}");
        assert_eq!(sender.deadline(1_000_000), None, "seed {seed}: acknowledged, no more resends");
        drop((sender, parent));
    }
}

/// Whole links keep their values. Cancelling UDP pauses transfers while retaining the newest value; have resumes it.
/// Reusing an object for a different key discards its queued old pieces and the parent rejects late old-key data.
#[test]
fn chat_transport_lifetime_and_whole_links_preserve_values() {
    let mut item = output();
    for (at, peer) in [Peer::App, Peer::Ssh, Peer::Udp].into_iter().enumerate() {
        let mut sender = part();
        let mut parent = part();
        let mut out = Out::default();
        out.peer = peer;
        out.test_open_room();
        let (key, records) = set(&mut sender, &item);
        sender.changed(0, &mut out);
        if peer != Peer::Udp {
            assert_eq!(out.envelopes, vec![whole(notify::Chat::Records(api::ChatRecordsState { object: 4, version: 1, records: Some(records) }))]);
            out.envelopes.clear();
            sender.changed(1, &mut out);
            assert_eq!((out.envelopes, sender.deadline(1000)), (vec![], None));
        } else {
            let old = out.envelopes.clone();
            sender.call(2, commands::ChatCancel::ID, &api::StateCancelParams { object: 4 }.encoded(), 1, &mut out);
            assert_eq!(out.envelopes, vec![Envelope::Result(api::EnvelopeResult { route: 0, call: 2, outcome: Outcome::Ok(vec![]) })]);
            assert_eq!(sender.deadline(1000), None);
            item.truncate(item.len() / 2);
            let (_, records) = set(&mut sender, &item);
            out.envelopes.clear();
            sender.changed(2, &mut out);
            assert_eq!(out.envelopes, vec![]);
            sender.call(3, commands::ChatHave::ID, &api::StateHaveParams { object: 4, root: vec![], count: 0, held: vec![] }.encoded(), 3, &mut out);
            let mut replies = Out::default();
            parent.relay(open(key), 0, &mut replies);
            let got: Vec<_> = out.envelopes.drain(..).flat_map(|e| parent.heard(0, e, 3, &mut replies)).collect();
            assert_eq!(got, vec![whole(notify::Chat::Records(api::ChatRecordsState { object: 4, version: 2, records: Some(records) }))]);
            parent.relay(open(ChatKey::List), 4, &mut replies);
            assert_eq!(old.into_iter().flat_map(|e| parent.heard(0, e, 4, &mut replies)).collect::<Vec<_>>(), vec![]);
            sender.call(4, commands::ChatOpen::ID, &api::ChatOpenParams { object: 4, key: ChatKey::List }.encoded(), 4, &mut out);
            let got: Vec<_> = out.envelopes.drain(..).flat_map(|e| parent.heard(0, e, 4, &mut replies)).collect();
            // The list names the chats the backend holds (chat 7, bound for its records).
            let list = sender.backend.borrow().list();
            assert_eq!(got, vec![whole(notify::Chat::List(api::ChatListState { object: 4, version: 3, list: Some(list) }))]);
            out.envelopes.clear();
            sender.call(5, commands::ChatClose::ID, &api::ChatCloseParams { object: 4 }.encoded(), 5, &mut out);
            parent.relay(Envelope::Call(EnvelopeCall { route: 0, call: 5, part: PART, command: commands::ChatClose::ID, params: api::ChatCloseParams { object: 4 }.encoded() }), 5, &mut replies);
            assert_eq!(sender.deadline(1000), None);
        }
        drop((sender, parent));
    }
}

#[test]
fn a_late_gone_does_not_end_a_reopened_object() {
    let mut sender = part();
    let mut parent = part();
    let mut out = Out::default();
    out.peer = Peer::Udp;
    out.test_open_room();
    let params = api::ChatOpenParams { object: 4, key: ChatKey::List }.encoded();
    sender.call(1, commands::ChatOpen::ID, &params, 0, &mut out);
    out.envelopes.clear();
    sender.call(2, commands::ChatClose::ID, &api::ChatCloseParams { object: 4 }.encoded(), 1, &mut out);
    sender.call(3, commands::ChatHave::ID, &api::StateHaveParams { object: 4, root: vec![], count: 0, held: vec![] }.encoded(), 2, &mut out);
    let mut up = Out::default();
    parent.relay(open(ChatKey::List), 3, &mut up);
    assert_eq!(out.envelopes.drain(..).flat_map(|e| parent.heard(0, e, 3, &mut up)).collect::<Vec<_>>(), vec![]);
    sender.call(4, commands::ChatOpen::ID, &params, 3, &mut out);
    let got: Vec<_> = out.envelopes.drain(..).flat_map(|e| parent.heard(0, e, 3, &mut up)).collect();
    assert_eq!(got, vec![whole(notify::Chat::List(api::ChatListState { object: 4, version: 2, list: Some(api::ChatList::default()) }))]);
    drop((sender, parent));
}

#[test]
fn queued_recovery_cannot_resume_a_cancelled_or_closed_receiver() {
    let mut parent = part();
    let call = |call, command, params| Envelope::Call(EnvelopeCall { route: 0, call, part: PART, command, params });
    let have = api::StateHaveParams { object: 4, root: vec![], count: 0, held: vec![] }.encoded();
    let mut out = Out::default();
    let opened = open(ChatKey::List);
    assert_eq!(parent.relay(opened.clone(), 0, &mut out), Some(opened));
    parent.relay(call(2, commands::ChatCancel::ID, api::StateCancelParams { object: 4 }.encoded()), 1, &mut out);
    assert_eq!(parent.relay(call(crate::relay::RESERVED, commands::ChatHave::ID, have.clone()), 2, &mut out), None);
    let resume = call(3, commands::ChatHave::ID, have.clone());
    assert_eq!(parent.relay(resume.clone(), 3, &mut out), Some(resume));
    parent.relay(call(4, commands::ChatClose::ID, api::ChatCloseParams { object: 4 }.encoded()), 4, &mut out);
    assert_eq!(parent.relay(call(crate::relay::RESERVED + 1, commands::ChatHave::ID, have), 5, &mut out), None);
    drop(parent);
}

/// 0.1.9 dispatch/list.rs collects harness summaries before answering chat.list. Exercise the
/// actual open/publication boundary: a not-yet-made row must not enter the client's activity window.
struct ListingFixture { part:Chat, root:std::path::PathBuf, key:api::ChatKeyTranscript }
impl ListingFixture {
    fn new(name:&str)->Self {
        let root=std::env::temp_dir().join(format!("dispatch-list-first-{}-{name}",std::process::id()));
        std::fs::create_dir_all(&root).unwrap();let path=root.join("transcript.jsonl");
        let part=part();
        let key=api::ChatKeyTranscript{key:"claude".into(),path:path.as_os_str().as_bytes().to_vec(),session:"00000000-0000-4000-8000-000000000101".into(),earlier:None,child:api::ChatChild::Open};
        part.backend.borrow_mut().receive(crate::chat::Event::Bound{binding:crate::chat::Binding{chat:7,terminal:1,process:api::SshProcess{pid:7,..Default::default()},session:Some(key.session.clone()),transcript:Some(path),directory:root.clone()},value:api::ChatValue{key:"claude".into(),..Default::default()}});
        Self{part,root,key}
    }
    fn write(&self,text:&str) {
        let line=format!("{{\"type\":\"assistant\",\"uuid\":\"reply\",\"sessionId\":\"{}\",\"timestamp\":\"2026-10-20T12:00:01.000Z\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"{text}\"}}]}}}}\n",self.key.session);
        std::fs::write(self.root.join("transcript.jsonl"),line).unwrap();
    }
    fn read(&mut self) {
        let mut backend=self.part.backend.borrow_mut();let manager=backend.summaries.as_mut().unwrap();
        manager.open(&self.key).unwrap();
        let key=transcript::Key::from(&self.key);
        for _ in 0..2000 {manager.step(100).unwrap();if manager.ready(&key){return}std::thread::sleep(std::time::Duration::from_millis(1));}
        panic!("list summary never completed")
    }
    fn open(&mut self,out:&mut crate::surface::Out) {
        use crate::parts::Part;
        self.part.call(1,commands::ChatOpen::ID,&api::ChatOpenParams{object:4,key:ChatKey::List}.encoded(),100,out);
    }
}
impl Drop for ListingFixture {fn drop(&mut self){let _=std::fs::remove_dir_all(&self.root);}}

#[test]
fn a_first_list_publishes_the_completed_summary_not_an_unpublished_window_row() {
    let mut fixture=ListingFixture::new("first");fixture.write("Local Claude fixture reply: background refresh");
    let mut out=crate::surface::Out::default();fixture.open(&mut out);
    assert!(fixture.part.opened[&4].sent.is_none(),"an unfinished summary is not a list answer");
    fixture.read();fixture.part.changed(101,&mut out);
    let sent=fixture.part.opened[&4].sent.as_ref().and_then(|value|value.as_ref()).expect("completed list pushed");
    let list=api::ChatList::decode(sent).unwrap();
    assert_eq!(list.chats[0].preview.as_deref(),Some("Local Claude fixture reply: background refresh"));
    assert_eq!(list.chats[0].time_ms,Some(1792497601000));
    assert_eq!(list.chats[0].reply_ms,Some(1792497601000));
}

#[test]
fn a_reopened_list_waits_for_its_own_summary_read_before_its_first_push() {
    use crate::parts::Part;
    let mut fixture=ListingFixture::new("reopen");fixture.write("old reply");
    let mut out=crate::surface::Out::default();fixture.open(&mut out);fixture.read();fixture.part.changed(101,&mut out);
    let sent=fixture.part.opened[&4].sent.as_ref().and_then(|value|value.as_ref()).unwrap();
    assert_eq!(api::ChatList::decode(sent).unwrap().chats[0].preview.as_deref(),Some("old reply"));
    fixture.part.call(2,commands::ChatClose::ID,&api::ChatCloseParams{object:4}.encoded(),102,&mut out);
    fixture.write("new background reply");fixture.open(&mut out);
    assert!(fixture.part.opened[&4].sent.is_none(),"open must not publish the previous read before the new read completes");
    fixture.read();fixture.part.changed(101,&mut out);
    let sent=fixture.part.opened[&4].sent.as_ref().and_then(|value|value.as_ref()).expect("completed list pushed");
    assert_eq!(api::ChatList::decode(sent).unwrap().chats[0].preview.as_deref(),Some("new background reply"));
}

// 0.1.9 (ba4c94696) helper/core/src/helper/activity.test.rs, dispatch/list.test.rs and harnesses/claude/src/archive.test.rs on
// ours: the chat list is pushed state (spec "Phase 2", "Small things"), told to a client that opened it, each chat's row at most once per
// window (window.rs); `told` is the list the client was last told.
fn told(fixture:&ListingFixture)->Option<api::ChatList>{fixture.part.opened.get(&4)?.sent.as_ref()?.as_ref().map(|bytes|api::ChatList::decode(bytes).unwrap())}
fn version(fixture:&ListingFixture)->u64{fixture.part.opened[&4].version}
fn set_busy(fixture:&ListingFixture,busy:bool){fixture.part.backend.borrow_mut().live.get_mut(&7).unwrap().value.busy=busy;}
/// The list's own read of the transcript again (chat.list's, list_open), till it is done.
fn reread(fixture:&mut ListingFixture){fixture.part.backend.borrow_mut().list_open().unwrap();fixture.read();}
fn line(session:&str,record:&str)->String{format!("{{\"sessionId\":\"{session}\",{record}}}\n")}

#[test]
fn list_clients_hear_of_state_changes_and_others_do_not() {
    let mut fixture=ListingFixture::new("hear");fixture.write("first");
    let mut out=crate::surface::Out::default();
    // No client has the list open: nothing is kept, timed or sent.
    set_busy(&fixture,true);fixture.part.changed(50,&mut out);
    assert!(fixture.part.opened.is_empty());
    // A client opens it: told at once.
    fixture.open(&mut out);fixture.read();fixture.part.changed(101,&mut out);
    assert_eq!(told(&fixture).unwrap().chats[0].busy,true);
    let first=version(&fixture);
    // The turn ends 100 ms later: held, due at the end of the window, then told as it is.
    set_busy(&fixture,false);fixture.part.changed(201,&mut out);
    assert_eq!((told(&fixture).unwrap().chats[0].busy,version(&fixture)),(true,first));
    assert_eq!(fixture.part.opened[&4].due,Some(101+window::WINDOW));
    fixture.part.changed(101+window::WINDOW,&mut out);
    assert_eq!((told(&fixture).unwrap().chats[0].busy,version(&fixture)),(false,first+1));
    assert_eq!(fixture.part.opened[&4].due,None);
}

#[test]
fn a_change_nobody_lists_is_taken_as_told() {
    let mut fixture=ListingFixture::new("nobody");fixture.write("first");
    let mut out=crate::surface::Out::default();
    for (busy,now) in [(true,100),(false,150),(true,200)] {set_busy(&fixture,busy);fixture.part.changed(now,&mut out);}
    assert!(fixture.part.opened.is_empty(),"nothing held for a list nobody has open");
    // A client opening the list after them is told it as it is, at once, nothing held.
    fixture.open(&mut out);fixture.read();fixture.part.changed(210,&mut out);
    assert_eq!(told(&fixture).unwrap().chats[0].busy,true);
    assert_eq!(fixture.part.opened[&4].due,None);
}

#[test]
fn a_row_keeps_its_fields_and_adds_reply_ms() {
    let mut fixture=ListingFixture::new("fields");
    let session=fixture.key.session.clone();
    let text=line(&session,r#""type":"user","uuid":"q1","timestamp":"2026-10-20T12:00:00.000Z","message":{"role":"user","content":"Fix the docs"}"#)
        +&line(&session,r#""type":"assistant","uuid":"a1","parentUuid":"q1","timestamp":"2026-10-20T12:00:03.000Z","message":{"role":"assistant","content":[{"type":"text","text":"Fixed."}]}"#)
        +&line(&session,r#""type":"ai-title","aiTitle":"Fix the docs""#)
        +&line(&session,r#""type":"user","uuid":"r1","parentUuid":"a1","timestamp":"2026-10-20T12:00:05.000Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}"#);
    std::fs::write(fixture.root.join("transcript.jsonl"),text).unwrap();
    set_busy(&fixture,true);
    let mut out=crate::surface::Out::default();fixture.open(&mut out);fixture.read();fixture.part.changed(101,&mut out);
    let row=told(&fixture).unwrap().chats[0].clone();
    let at=|stamp:&str|super::date::parse(stamp);
    assert_eq!((row.chat,row.terminal,row.harness.as_str(),row.busy),(7,Some(1),"",true));
    assert_eq!(row.cwd.as_deref(),Some(fixture.root.as_os_str().as_bytes()));
    // The transcript's title when the agent names none; the newest record's time; the reply, its answer's.
    assert_eq!(row.title.as_deref(),Some("Fix the docs"));
    assert_eq!(row.preview.as_deref(),Some("Fixed."));
    assert_eq!(row.time_ms,at("2026-10-20T12:00:05.000Z"));
    assert_eq!(row.reply_ms,at("2026-10-20T12:00:03.000Z"));
}

#[test]
fn a_listed_transcript_publishes_its_row_only_when_what_it_shows_changes() {
    let mut fixture=ListingFixture::new("row-push");fixture.write("answer 1");
    let session=fixture.key.session.clone();
    let append=|fixture:&ListingFixture,text:&str|{use std::io::Write;std::fs::OpenOptions::new().append(true).open(fixture.root.join("transcript.jsonl")).unwrap().write_all(text.as_bytes()).unwrap();};
    let mut out=crate::surface::Out::default();fixture.open(&mut out);fixture.read();fixture.part.changed(101,&mut out);
    let first=version(&fixture);
    // A tool result: a newer record, the same answer: nothing to publish.
    append(&fixture,&line(&session,r#""type":"user","uuid":"r1","timestamp":"2026-10-20T12:40:00.000Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}"#));
    reread(&mut fixture);fixture.part.changed(1_000,&mut out);
    assert_eq!(version(&fixture),first);
    // A new answer.
    append(&fixture,&line(&session,r#""type":"assistant","uuid":"a2","timestamp":"2026-10-20T12:41:00.000Z","message":{"role":"assistant","content":[{"type":"text","text":"answer 2"}]}"#));
    reread(&mut fixture);fixture.part.changed(2_000,&mut out);
    let row=told(&fixture).unwrap().chats[0].clone();
    assert_eq!((row.preview.as_deref(),row.reply_ms,version(&fixture)),(Some("answer 2"),super::date::parse("2026-10-20T12:41:00.000Z"),first+1));
    // No longer listed: nothing is published to the client.
    use crate::parts::Part;
    fixture.part.call(2,commands::ChatClose::ID,&api::ChatCloseParams{object:4}.encoded(),2_001,&mut out);
    append(&fixture,&line(&session,r#""type":"assistant","uuid":"a3","timestamp":"2026-10-20T12:42:00.000Z","message":{"role":"assistant","content":[{"type":"text","text":"answer 3"}]}"#));
    fixture.part.changed(3_000,&mut out);
    assert!(fixture.part.opened.is_empty());
}

/// Over UDP a value's pieces are made only while the link has room for them: with none, nothing is made (the value is
/// not lost); the next pass with room makes it, whole.
#[test]
fn a_udp_value_waits_for_the_links_room() {
    let item = output();
    let mut sender = part();
    let mut out = Out::default();
    out.peer = Peer::Udp;
    let (_, _) = set(&mut sender, &item);
    sender.changed(0, &mut out);
    assert_eq!(out.envelopes, vec![], "no room: nothing made");
    out.test_open_room();
    sender.changed(1, &mut out);
    assert!(out.envelopes.len() > 2, "with room the value's pieces are made");
}

/// A long value's next one waits for its pace. When that ends with the same value (the chat changed elsewhere: another
/// tool, its state), nothing is sent and nothing stays due: a time left in the past had the helper pass without a pause
/// for as long as the value stood, which a finished tool's output does until it is closed.
#[test]
fn a_paced_value_that_stayed_the_same_is_due_no_more() {
    let items = output();
    let mut sender = part();
    let mut out = Out::default();
    let (_, records) = set(&mut sender, &items);
    assert!(records.encoded().len() as u64 >= PACED, "a paced value");
    sender.changed(0, &mut out);
    let (sent, paced) = (out.envelopes.len(), sender.opened[&4].paced.expect("the next waits"));
    set(&mut sender, &items);
    sender.changed(1, &mut out);
    assert_eq!(sender.opened[&4].due, Some(paced), "the change is looked at once the pace ends");
    sender.changed(paced, &mut out);
    assert_eq!(out.envelopes.len(), sent, "the same value is not sent again");
    assert_eq!(sender.opened[&4].due, None);
    assert!(crate::parts::Part::deadline(&sender, paced).is_none_or(|at| at > paced), "nothing asks for a pass now");
}
