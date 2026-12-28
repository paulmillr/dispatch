use super::*;

/// A successful predicate can precede a background task's wire admission. Returning to the test before that
/// task exists lets its next line cancel work that the recording actually sent.

/// A state report the app sends as its UI reports (a pane's pty.settings on each size its view gets) is never waited
/// for, and the continuation cut is no exception: two recorded pty.settings of one terminal that read the same, the app
/// reporting once (the peer takes it for the older), leave the newer one unsent, and the continuation whose cut admitted
/// both still resumes. A call that is no report still holds it until the app sends it (ChatConversations
/// testAnOpenSessionsLiveStateReplacesTheProbe stalled at MobileTestSupport.swift:337 on such a pty.settings).

/// Identical pure key reads belong to distinct reverse callbacks even when both are background work.
/// Reversing those callbacks must not swap their answers across the trust reply that separates them.
#[test]
fn identical_nested_reads_keep_their_reverse_callback_causes() {
    use messages::value::{map,text,unsigned};
    let owner=|received|applications::Caller::read(messages::value::view(&map(vec![
        ("source",map(vec![("start",unsigned(1)),("received",unsigned(11))])),("epoch",unsigned(12)),
        ("route",unsigned(0)),("call",unsigned(1)),("owner",text("")),
        ("parent",map(vec![("start",unsigned(1)),("received",unsigned(received))]))]))).unwrap().owner;
    let key=Command::Ssh(command::Ssh::Key(messages::api::SshKeyParams{
        source:messages::api::SshKeySource::PublicLine(messages::api::SshKeySourcePublicLine{line:"ssh-ed25519 fixture".into()}),comment:None}));
    let (mut peer,app,_)=recording(&[key.clone(),key]);
    peer.origins.insert((0,1),owner(10));peer.origins.insert((0,2),owner(11));peer.start().unwrap();
    peer.send_owned(app[1].clone(),owner(11)).unwrap();
    assert_eq!(peer.calls.get(&(0,2)),Some(&(2+u64::from(SHIFT))));
    assert!(!peer.calls.contains_key(&(0,1)));
    peer.send_owned(app[0].clone(),owner(10)).unwrap();
    assert_eq!(peer.calls.get(&(0,1)),Some(&(1+u64::from(SHIFT))));
}


/// The test and a background refresh can open the same list concurrently. Their object IDs alone cannot say which
/// invocation owns which recorded reply; a captured caller cause must survive the reversed arrival order.
#[test]
fn concurrent_identical_opens_keep_their_recorded_callers() {
    let open=|object|Command::Chat(command::Chat::Open(messages::api::ChatOpenParams{object,key:messages::api::ChatKey::List}));
    let (mut peer,app,_)=recording(&[open(21),open(22)]);
    peer.origins.insert((0,1),("check".into(),None));
    peer.origins.insert((0,2),(String::new(),None));
    peer.start().unwrap();
    // The native test opened first. The replay's background task runs first, with its own new object ID.
    peer.send_owned(app[1].clone(),(String::new(),None)).unwrap();
    assert_eq!(peer.calls.get(&(0,2)),Some(&(2+u64::from(SHIFT))));
    assert!(!peer.calls.contains_key(&(0,1)));
    peer.send_owned(app[0].clone(),("check".into(),None)).unwrap();
    assert_eq!(peer.calls.get(&(0,1)),Some(&(1+u64::from(SHIFT))));
    assert_eq!(peer.objects.get(&21),Some(&(21+SHIFT)));
    assert_eq!(peer.objects.get(&22),Some(&(22+SHIFT)));
}

/// Recorder and business links are independent. A request can beat its caller fact to replay, but cannot consume
/// a native object until the fact arrives; a stale source or duplicate fact must fail instead of guessing an owner.

/// An external restore must not deliver its business effects before the app actually invokes it. Other inputs,
/// kinds and repeat indices cannot release that cause; a source not born at the cut has received nothing yet.
#[test]
fn external_action_frontiers_hold_until_the_exact_invocation() {
    use messages::value::{bytes, list, map, text, unsigned};
    let input=text("restore");
    let cut=map(vec![("start",unsigned(1)),("received",unsigned(108)),("admitted",unsigned(12)),("applied",unsigned(7)),("active",list(vec![]))]);
    let mut actions=applications::Actions::default();
    assert_eq!(actions.cap(1),None); // Metadata-free captures do not acquire a new boundary.
    actions.insert(&SystemCallParams{kind:"replay.application.action".into(),value:Some(map(vec![
        ("kind",text("test.fixture")),("input",bytes(&input.encoded())),("index",unsigned(2)),("before",list(vec![cut]))])),..Default::default()}).unwrap();
    assert_eq!(actions.cap(1),Some(108));
    assert_eq!(actions.cap(2),Some(0));
    for (kind,value,at) in [("test.fixture",text("open"),2),("test.other",input.clone(),2),("test.fixture",input.clone(),1)] {
        actions.invoke(&SystemCallParams{kind:kind.into(),value:Some(value),at:Some(at),..Default::default()});
        assert_eq!(actions.cap(1),Some(108));
    }
    actions.invoke(&SystemCallParams{kind:"test.fixture".into(),value:Some(input),at:Some(2),..Default::default()});
    assert_eq!(actions.cap(1),None);
    assert_eq!(actions.cap(2),None);
}

/// A check and the calls it names go over different links: one that comes first waits for its call, and for no other.
/// (iPhone replays on a busy machine failed 'unknown actual admission frontier'.)
#[test]
fn a_check_waits_for_the_call_it_names() {
    use messages::value::{list, map, text, unsigned};
    let cut=|start,admitted|map(vec![("start",unsigned(start)),("received",unsigned(3)),("admitted",unsigned(admitted)),("applied",unsigned(0)),("active",list(vec![]))]);
    let check=|kind:&str,name:&str,cuts:Vec<_>,ends:bool|{
        let snapshot=map(vec![(name,list(cuts))]);
        let params=if ends{SystemCallParams{kind:kind.into(),value:Some(text("check")),result:Some(snapshot),..Default::default()}}
            else{SystemCallParams{kind:kind.into(),value:Some(snapshot),..Default::default()}};
        Envelope::Call(EnvelopeCall{route:0,call:9,part:commands::SystemCall::PART,command:commands::SystemCall::ID,params:params.encoded()})
    };
    let admitted=applications::Admitted::from([(1,BTreeMap::from([(7,None)]))]);
    let waits=|envelope:&Envelope,closed:&[u64]|applications::overtakes(envelope,&admitted,&closed.iter().copied().collect());
    for (kind,name,ends) in [("replay.check.started","before",false),("replay.check","after",true)] {
        assert!(!waits(&check(kind,name,vec![cut(1,7),cut(2,0)],ends),&[]),"the call came, the other source sent none");
        assert!(waits(&check(kind,name,vec![cut(1,8)],ends),&[]),"the call is still under way");
        assert!(waits(&check(kind,name,vec![cut(1,7),cut(2,4)],ends),&[]),"another source's is");
        assert!(!waits(&check(kind,name,vec![cut(2,4)],ends),&[2]),"an ended source brings nothing more");
    }
    assert!(!waits(&check("replay.check","after",vec![cut(1,8)],false),&[]),"a wake names no snapshot");
}

/// A test edit that moves lines renames a continuation (`step.File.swift:LINE`) but keeps its order: it takes the
/// recorded one, as a step does, the line for reports only. One with no recorded counterpart left, or sent twice, still
/// diverges (79 iPhone replays failed 'unknown or duplicate continuation' after an edit three lines long).
#[test]
fn continuations_take_the_recorded_ones_by_order_whatever_their_lines() {
    let key=|name:&str,index|(name.to_string(),index);
    let mut sequence=applications::Continuations::default();
    for (name,index) in [("step.T.swift:10",0),("step.T.swift:20",0),("step.T.swift:10",1),("step.teardown",0)] { sequence.record(key(name,index)) }
    assert_eq!(sequence.take(&key("step.T.swift:13",0)),Some(key("step.T.swift:10",0)));
    assert_eq!(sequence.take(&key("step.T.swift:23",0)),Some(key("step.T.swift:20",0)));
    assert_eq!(sequence.take(&key("step.T.swift:13",1)),Some(key("step.T.swift:10",1)));
    assert_eq!(sequence.take(&key("step.T.swift:13",1)),None, "sent twice");
    assert_eq!(sequence.take(&key("step.Other.swift:10",0)),None, "another file's is no recorded one");
    assert_eq!(sequence.take(&key("step.teardown",0)),Some(key("step.teardown",0)));
    assert_eq!(sequence.take(&key("step.teardown",1)),None, "none left");
    assert_eq!(sequence.of(&key("step.T.swift:23",0)),Some(&key("step.T.swift:20",0)));
}

/// Independent action streams can be invoked in either order. Completing a later stream never releases the
/// earlier stream's still-uninvoked cause, and it never requires a global invocation sequence.
#[test]
fn external_action_streams_remain_independent() {
    use messages::value::{bytes, list, map, text, unsigned};
    for order in [[0,1],[1,0]] {
        let mut actions=applications::Actions::default();
        for (name,received) in [("first",10),("second",20)] {
            let cut=map(vec![("start",unsigned(1)),("received",unsigned(received)),("admitted",unsigned(0)),("applied",unsigned(0)),("active",list(vec![]))]);
            actions.insert(&SystemCallParams{kind:"replay.application.action".into(),value:Some(map(vec![
                ("kind",text("test.fixture")),("input",bytes(&text(name).encoded())),("index",unsigned(0)),("before",list(vec![cut]))])),..Default::default()}).unwrap();
        }
        for (step,which) in order.into_iter().enumerate() {
            actions.invoke(&SystemCallParams{kind:"test.fixture".into(),value:Some(text(["first","second"][which])),at:Some(0),..Default::default()});
            assert_eq!(actions.cap(1),if step==1{None}else{Some(if which==0{20}else{10})});
        }
    }
}

// Re-send live capture inputs through the same per-stream indexing as AppReplay.
fn read(path:&Path)->io::Result<(Vec<Frame>,Vec<(SystemRow,u64)>)> {
    let mut counts=BTreeMap::<(String,Vec<u8>),u64>::new();
    let files=super::links(path.parent().unwrap())?;
    for file in files.iter().take_while(|file|file.as_path()!=path) {
        for frame in super::read(file)?.0 {
            if frame.read && let Some(Envelope::Call(call))=frame.envelope && let Some(params)=io(&call) {
                *counts.entry(stream(&params)).or_default()+=1;
            }
        }
    }
    let (mut frames,rows)=super::read(path)?;
    for frame in &mut frames {
        if frame.read && let Some(Envelope::Call(call))=&mut frame.envelope && let Some(mut params)=io(call) {
            let at=counts.entry(stream(&params)).or_default();
            if params.at.is_none(){params.at=Some(*at)};*at+=1;call.params=params.encoded();
        }
    }
    // Live system.call acknowledges the captured row; replay answers its captured value.
    let values:BTreeMap<_,_>=frames.iter().filter_map(|frame|{
        if !frame.read{return None}
        let Some(Envelope::Call(call))=&frame.envelope else{return None};
        io(call).map(|params|((call.route,call.call),params))
    }).collect();
    for frame in &mut frames {
        if !frame.read && let Some(Envelope::Result(reply))=&mut frame.envelope && reply.outcome==Outcome::Ok(SystemCall::default().encoded()) && let Some(params)=values.get(&(reply.route,reply.call)) {
            reply.outcome=Outcome::Ok(SystemCall{result:params.result.clone(),error:params.error.clone(),..Default::default()}.encoded());
        }
    }
    Ok((frames,rows))
}



/// How far a new run's numbers are from the recording's: the app numbers its calls and objects anew each run.
const SHIFT: u32 = 100_000;
/// Where the app's own call numbers for frames this link's recording lacks begin (a carry, the echo of a row the next
/// link kept): their results are no recorded frames.
const FRESH: u64 = 1 << 41;

/// `envelope` as the app sends it again: its calls, objects and journal tickets renumbered.
fn again(envelope: &Envelope) -> Envelope {
    let objects = &mut |id: u32| id.wrapping_add(SHIFT);
    let tickets = &mut |t: u64| t.wrapping_add(u64::from(SHIFT));
    match envelope.clone() {
        Envelope::Call(mut c) => {
            c.call = c.call.wrapping_add(u64::from(SHIFT));
            c.params = Command::tickets_mut(c.part, c.command, &Command::objects_mut(c.part, c.command, &c.params, objects).unwrap(), tickets).unwrap();
            Envelope::Call(c)
        }
        Envelope::Cancel(mut c) => { c.call = c.call.wrapping_add(u64::from(SHIFT)); Envelope::Cancel(c) }
        other => other,
    }
}

/// What the peer sent, numbered back as recorded (the inverse of `again` on the helper's frames).
fn back(envelope: Envelope, calls: &BTreeMap<u64, (u16, u16)>) -> Envelope {
    let objects = &mut |id: u32| id.wrapping_sub(SHIFT);
    let numbers = &mut |n: u64| n.wrapping_sub(u64::from(SHIFT));
    match envelope {
        Envelope::Result(mut r) => {
            r.call = r.call.wrapping_sub(u64::from(SHIFT));
            if let (Outcome::Ok(bytes), Some(&(part, command))) = (&r.outcome, calls.get(&r.call)) {
                r.outcome = Outcome::Ok(Command::result_objects_mut(part, command, bytes, objects).unwrap());
            }
            Envelope::Result(r)
        }
        Envelope::Notify(mut n) => {
            let data = Notify::calls_mut(n.part, n.notify, &Notify::objects_mut(n.part, n.notify, &n.data, objects).unwrap(), numbers).unwrap();
            n.data = Notify::tickets_mut(n.part, n.notify, &data, &mut |t| t.wrapping_sub(u64::from(SHIFT))).unwrap();
            Envelope::Notify(n)
        }
        Envelope::Call(mut c) => { c.params = Command::calls_mut(c.part, c.command, &Command::objects_mut(c.part, c.command, &c.params, objects).unwrap(), numbers).unwrap(); Envelope::Call(c) }
        other => other,
    }
}

/// A recorded link run again by its app, as the helper start of its case (the folder it is in) it was: the app's frames
/// renumbered, each segment's (its frames between helper frames and journal rows) in reverse order, after it carried the
/// lifetimes it has open (opened on the case's earlier links, not ended there); what came back numbered back, and the
/// helper's recorded frames, each group in order. A keyed run's results go out as its calls come: those are compared
/// apart. The echo of an observation an earlier link asked (the app got its answer there, at once) is not sent again.
fn replay(path: &Path) -> io::Result<(Vec<Envelope>, Vec<Envelope>)> {
    run(path, false, false).map(|(sent, recorded, _)| (sent, recorded))
}

/// `replay`, and with `early` the app's independent calls (a segment's calls sharing nothing with what came before
/// them) sent one segment early, before the helper frames it followed in the recording: how many chains moved. With
/// `beats` the app says what it took (the link's heartbeat) before every envelope it sends.
fn run(path: &Path, early: bool, beats: bool) -> io::Result<(Vec<Envelope>, Vec<Envelope>, usize)> {
    let case = path.parent().expect("a link is in its case's folder");
    let links = links(case)?;
    let start = links.iter().position(|link| link == path).expect("a link of its case");
    let (mut open, mut asked) = (BTreeMap::new(), BTreeSet::new());
    for link in &links[..start] {
        for (row, _) in read(link)?.1 {
            match row {
                SystemRow::Open(p) if observes(&p) => { asked.insert(p.ticket); }
                SystemRow::Open(p) => { open.insert(p.ticket, p); }
                SystemRow::Answer(messages::api::SystemAnswerParams { ticket, .. }) | SystemRow::Failure(messages::api::SystemFailureParams { ticket, .. }) => { open.remove(&ticket); }
                SystemRow::Input(p) if p.kind == "in.exit" || p.kind == "in.end" => { open.remove(&p.ticket); }
                _ => {}
            }
        }
    }
    let (frames, _) = read(path)?;
    let calls: BTreeMap<u64, (u16, u16)> = frames.iter().filter_map(|f| match &f.envelope { Some(Envelope::Call(c)) if f.read => Some((c.call, (c.part, c.command))), _ => None }).collect();
    let echoed: BTreeSet<u64> = frames.iter().filter_map(|f| match &f.envelope { Some(Envelope::Call(c)) if f.read && row(c) && ticket(c).is_some_and(|t| asked.contains(&t)) => Some(c.call), _ => None }).collect();
    let recorded: Vec<Envelope> = frames.iter().filter(|f| !f.read).filter_map(|f| f.envelope.clone()).filter(|e| !matches!(e, Envelope::Result(r) if echoed.contains(&r.call))).collect();
    let rowed = |segment: &[Envelope]| matches!(segment, [Envelope::Call(c)] if row(c));
    let mut segments: Vec<Vec<Envelope>> = vec![Vec::new()];
    for f in frames.iter().filter(|f| !matches!(&f.envelope, Some(Envelope::Call(c)) if f.read && echoed.contains(&c.call))) {
        match (&f.envelope, f.read) {
            (Some(e @ Envelope::Call(c)), true) if row(c) => { segments.push(vec![again(e)]); segments.push(Vec::new()) }
            (Some(e), true) => segments.last_mut().unwrap().push(again(e)),
            _ if !segments.last().unwrap().is_empty() => segments.push(Vec::new()),
            _ => {}
        }
    }
    let mut segments: Vec<Vec<Envelope>> = segments.into_iter().map(|s| if rowed(&s) { s } else { reordered(s) }).collect();
    let mut moved = 0;
    for k in (1..segments.len()).filter(|_| early) {
        if rowed(&segments[k]) { continue }
        let seen: Vec<u64> = segments[..k].iter().flatten().flat_map(marks).collect();
        let (free, kept): (Vec<_>, Vec<_>) = segments[k].drain(..).partition(|e| matches!(e, Envelope::Call(_)) && marks(e).iter().all(|m| !seen.contains(m)));
        moved += free.len();
        segments[k] = kept;
        let last = segments[k - 1].pop();
        segments[k - 1].extend(free.into_iter().chain(last));
    }
    let carries = open.into_values().enumerate().map(|(n, p)| again(&carry(FRESH | n as u64, p)));
    let mut peer = Peer::open(case, start)?;
    let beat = |bytes: u64| Envelope::Notify(EnvelopeNotify { route: 0, part: commands::SshOpen::PART, notify: 1, data: messages::api::SshReceived { bytes }.encoded() });
    let app = carries.chain(segments.into_iter().flatten()).enumerate().flat_map(|(n, e)| beats.then(|| beat(n as u64)).into_iter().chain([e])).collect();
    let (sent, _) = drive(&mut peer, app)?;
    peer.finish()?;
    Ok((sent.into_iter().filter(|e| !matches!(e, Envelope::Result(r) if r.call >= FRESH)).map(|e| back(e, &calls)).collect(), recorded, moved))
}

/// The app's system.carry numbered `call`: lifetime `p` it has open, carried over to a new helper.
fn carry(call: u64, p: SystemOpenParams) -> Envelope {
    Envelope::Call(EnvelopeCall { route: 0, call, part: commands::SystemCarry::PART, command: commands::SystemCarry::ID, params: p.encoded() })
}

/// The journal row the peer gave (system.row), if `envelope` is one.
fn given(envelope: &Envelope) -> Option<messages::api::SystemEventParams> {
    let Envelope::Notify(n) = envelope else { return None };
    match Notify::read(n.part, n.notify, &n.data) { Some(Notify::System(messages::api::notify::System::Row(p))) => Some(p), _ => None }
}

/// The app's echo of a row the peer gave, as it records it: the call its kind is (a result an answer, an error a
/// failure, an input itself) with the row's ticket and value, numbered `call`.
fn echo(row: &messages::api::SystemEventParams, call: u64) -> Envelope {
    let (ticket, value) = (row.ticket, row.value.clone());
    let (command, params) = match row.kind.as_str() {
        "in.result" => (commands::SystemAnswer::ID, messages::api::SystemAnswerParams { ticket, value }.encoded()),
        "in.error" => (commands::SystemFailure::ID, messages::api::SystemFailureParams { ticket, failure: value }.encoded()),
        _ => (commands::SystemInput::ID, row.encoded()),
    };
    Envelope::Call(EnvelopeCall { route: 0, call, part: commands::SystemAnswer::PART, command, params })
}

/// The app sending `app` (a recorded link's frames as it numbers them) to `peer`: in order, each journal row the peer
/// gives echoed as it comes (the app takes a row when it arrives: the echo is the first recorded row of its ticket still
/// to send, or one numbered anew for a row the next link kept), a recorded row not given yet waited for while the next
/// frames go (the app's other work goes on: a step's open frees its check window's inputs). The app sent only what the
/// recording has: an `unrecorded` row is the peer missing it. What the peer sent but the rows, and the rows it gave.
fn drive(peer: &mut Peer, app: Vec<Envelope>) -> io::Result<(Vec<Envelope>, Vec<messages::api::SystemEventParams>)> {
    let mut items: std::collections::VecDeque<Envelope> = app.into();
    let (mut sent, mut rows, mut gave) = (Vec::new(), std::collections::VecDeque::new(), Vec::new());
    let take = |out: Vec<Envelope>, sent: &mut Vec<Envelope>, rows: &mut std::collections::VecDeque<messages::api::SystemEventParams>| {
        for e in out { match given(&e) { Some(row) => rows.push_back(row), None => sent.push(e) } }
    };
    let rowed = |e: &Envelope| match e { Envelope::Call(c) if row(c) => ticket(c), _ => None };
    { let out = peer.start()?; peer.wrote(&out); take(out, &mut sent, &mut rows); }
    for _ in 0.. {
        if let Some(row) = rows.pop_front() {
            if row.kind == "unrecorded" { return Err(invalid(format!("the peer has no recorded rows for ticket {}", row.ticket))) }
            let call = match items.iter().position(|e| rowed(e) == Some(row.ticket)).and_then(|at| items.remove(at)) {
                Some(Envelope::Call(c)) => c.call,
                _ => FRESH | 1 << 40 | gave.len() as u64,
            };
            { let out = peer.send(echo(&row, call))?; peer.wrote(&out); take(out, &mut sent, &mut rows); }
            gave.push(row);
            continue;
        }
        let Some(front) = items.front() else { break };
        let at = if rowed(front).is_some() { items.iter().position(|e| rowed(e).is_none()).ok_or_else(|| invalid("a recorded journal row the peer never gave".into()))? } else { 0 };
        let next = items.remove(at).unwrap();
        { let out = peer.send(next)?; peer.wrote(&out); take(out, &mut sent, &mut rows); }
    }
    Ok((sent, gave))
}

/// What ties an app frame to others: its call, its objects, its key.
fn marks(e: &Envelope) -> Vec<u64> {
        let mut marks = Vec::new();
        match e {
            Envelope::Call(c) => {
                marks.push(c.call);
                Command::objects(c.part, c.command, &c.params, &mut |id| marks.push(u64::from(id) << 32));
                if let Some(key) = key(c) {
                    use std::hash::{Hash, Hasher};
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    key.hash(&mut h);
                    marks.push(h.finish() | 1 << 62);
                }
            }
            Envelope::Cancel(c) => marks.push(c.call),
            Envelope::Result(r) => marks.push(r.call | 1 << 63),
            _ => {}
        }
        marks
}

/// A segment as another run may send it: the app's independent work (frames sharing no object, no call and no key,
/// its chains) in reverse order, each chain's own frames in theirs.
fn reordered(segment: Vec<Envelope>) -> Vec<Envelope> {
    let mut chains: Vec<(Vec<u64>, Vec<Envelope>)> = Vec::new();
    for envelope in segment {
        let mine = marks(&envelope);
        match chains.iter_mut().find(|(seen, _)| mine.iter().any(|m| seen.contains(m))) {
            Some((seen, frames)) => { seen.extend(mine); frames.push(envelope) }
            None => chains.push((mine, vec![envelope])),
        }
    }
    chains.into_iter().rev().flat_map(|(_, frames)| frames).collect()
}

/// Sorted, objects named by their first appearance: a keyed run's results leave the recorded order (each of the
/// app's calls gets its run's at once), and calls alike but for their objects that came in another order pair their
/// objects as they came (the frames each object gets are what count, not its recorded number).
fn sorted(envelopes: Vec<Envelope>) -> Vec<Envelope> {
    let mut names = BTreeMap::new();
    let name = &mut |id: u32| { let next = names.len() as u32; *names.entry(id).or_insert(next) };
    let mut out: Vec<Envelope> = envelopes.into_iter().map(|e| match e {
        Envelope::Notify(mut n) => { n.data = Notify::objects_mut(n.part, n.notify, &n.data, name).unwrap(); Envelope::Notify(n) }
        Envelope::Call(mut c) => { c.params = Command::objects_mut(c.part, c.command, &c.params, name).unwrap(); Envelope::Call(c) }
        other => other,
    }).collect();
    out.sort();
    out
}


/// Every helper start of a real recorded case answers its app run again: its calls, objects and journal tickets
/// numbered anew, its independent work in another order, its journal rows given and echoed, its lifetimes carried over
/// helper starts; the helper's frames come back as recorded (keyed runs' results as their calls come).

/// Spec "helper interfaces": the link's heartbeat (how much the app took) is link control, not the exchange: an app run
/// that says what it took before every envelope it sends gets the same answers; nothing waits for a heartbeat.

/// A helper killed while it ran leaves its link capture cut (never finished): its link reads as recorded up to the
/// cut, then ends there, as the app saw it end.

/// A terminal's renderer child (it connected back) is the app's own loop: what the app draws for it and types to it
/// (keys, pointer, replies, in the app's encoding) is never compared, and the typed bytes it hands back (a pty not raw
/// yet turns CR into NL) come once the app typed them, past what else it typed (a pointer report the recording lacks):
/// replay never types ahead of the test. Focus reports follow window activation, which the run decides: nothing waits on
/// them. While the test waits for its step (typing nothing), a hand-back of what this run never typed goes on.

/// What the app sends on a lifetime the recording ended (its exit given: the app acted before it took that end, while
/// capture's had stopped and recorded nothing) is dropped; the link replays as recorded.

/// A recorded output the app never sends holds what its lifetime has after it (only that: a lifetime is its own stream):
/// the app's next output on it differs, and the end names the output whose place was never reached.

/// A lifetime the app carries to its next helper (system.carry, its ticket the app's) is the one the recording had open
/// where that helper's link starts, of its kind and input: the rows the recording kept for it there come with the app's
/// ticket, and wait for it. One the recording had not open there is work it never saw: nothing comes for it.

/// An observation the app asks as its helper's link ends gets the answer the recording kept on the next helper's link
/// (the world answered after the helper changed): the newest answer of its kind and input is the case's, not the link's.

/// A frame the recording does not have where the app sends it ends the replay naming the recorded frame it expected.

/// A request the recording lacks anywhere (UI timing: a run sends it or not; spec "Replays": app replay as the old app's)
/// gets the recording's answer when that is unambiguous (every recorded equal request answered alike, or its command
/// only ever acknowledged), else the helper's `unavailable`; while an equal recorded one is still unanswered, nothing.
#[test]
fn a_request_the_recording_lacks_gets_its_unambiguous_answer_or_unavailable() {
    let call = |call: u64, command: Command| { let (part, id) = command.id(); Envelope::Call(EnvelopeCall { route: 0, call, part, command: id, params: command.encoded() }) };
    let result = |call: u64, outcome: Outcome| Envelope::Result(EnvelopeResult { route: 0, call, outcome });
    let focus = |pane: u16| Command::Mux(command::Mux::Focus(messages::api::MuxFocusParams { pane: Some(pane) }));
    let links = || Command::Local(command::Local::Links(messages::api::LocalLinksParams { debug: false }));
    let (none, one) = (messages::api::LocalLinks::default().encoded(), messages::api::LocalLinks { links: vec![messages::api::LocalLink { route: 1, ..Default::default() }] }.encoded());
    let stats = Command::Stats(command::Stats::Get(messages::api::StatsGetParams {}));
    let open = |object: u32| Command::Pty(command::Pty::Open(messages::api::PtyOpenParams { object, pane: 1, grid: None, above: None }));
    let mut peer = captured(vec![
        (true, Some(call(5, open(1)))), (false, Some(result(5, Outcome::Ok(Vec::new())))),
        (true, Some(call(1, focus(1)))), (false, Some(result(1, Outcome::Ok(Vec::new())))),
        (true, Some(call(2, links()))), (false, Some(result(2, Outcome::Ok(none.clone())))),
        (true, Some(call(3, links()))), (false, Some(result(3, Outcome::Ok(one)))),
        (true, Some(call(4, Command::Stats(command::Stats::Get(messages::api::StatsGetParams {}))))),
        (false, None),
    ]);
    let unavailable = Outcome::Error("unavailable: Not in the recording: the helper did not answer this request.".into());
    let fresh = u64::from(SHIFT);
    let mut sent = peer.start().unwrap();
    for recorded in [call(5, open(1)), call(1, focus(1)), call(2, links()), call(3, links()), call(4, stats.clone())] { sent.extend(peer.send(again(&recorded)).unwrap()); }
    let close = Command::Pty(command::Pty::Close(messages::api::PtyCloseParams { object: 78 }));
    for (n, command) in [focus(2), links(), Command::Stats(command::Stats::Get(messages::api::StatsGetParams {})), Command::Mux(command::Mux::Kill(Default::default())), open(77), close].into_iter().enumerate() {
        sent.extend(peer.send(call(fresh + 10 + n as u64, command)).unwrap());
    }
    assert_eq!(sent.into_iter().filter(|e| matches!(e, Envelope::Result(r) if r.call >= fresh + 10)).collect::<Vec<_>>(), vec![
        result(fresh + 10, Outcome::Ok(Vec::new())),
        result(fresh + 11, unavailable.clone()),
        result(fresh + 13, unavailable),
        result(fresh + 14, Outcome::Ok(Vec::new())),
        result(fresh + 15, Outcome::Ok(Vec::new())),
    ], "an acknowledged command's answer; answers that differ: unavailable; stats.get still unanswered: nothing; never recorded: unavailable; \
        an open of an object the recording never paired: its command's answer; a close never recorded: acknowledged, as every part does");
}

/// The app's link ending before requests the recording has (UI timing) ends them with it; a cancel the recording lacks of
/// a call the replay answered raced that answer: dropped (spec "Replays": app replay as the old app's).
#[test]
fn requests_never_sent_end_with_the_link_and_a_late_cancel_is_dropped() {
    let call = |call: u64, command: Command| { let (part, id) = command.id(); Envelope::Call(EnvelopeCall { route: 0, call, part, command: id, params: command.encoded() }) };
    let result = |call: u64| Envelope::Result(EnvelopeResult { route: 0, call, outcome: Outcome::Ok(Vec::new()) });
    let launches = || Command::Chat(command::Chat::Launches(messages::api::ChatLaunchesParams {}));
    let mut peer = captured(vec![(true, Some(call(1, launches()))), (false, Some(result(1))), (true, Some(call(2, launches()))), (false, Some(result(2))), (false, None)]);
    peer.start().unwrap();
    let first = again(&call(1, launches()));
    assert_eq!(peer.send(first.clone()).unwrap().len(), 1);
    let Envelope::Call(sent) = &first else { unreachable!() };
    assert_eq!(peer.send(Envelope::Cancel(messages::api::EnvelopeCancel { route: 0, call: sent.call })).unwrap(), Vec::new());
    peer.finish().unwrap();
}

/// The app sends nothing on a route after its ssh.close: a call it has not sent there by then never comes (its own work,
/// an integration's next query, reached the helper before the route ended only in the recording). It holds no step:
/// the step recorded after it is answered once the app closed the route.
#[test]
fn a_call_unsent_when_the_app_closes_its_route_holds_no_step() {
    let call = |route: u64, call: u64, command: Command| { let (part, id) = command.id(); Envelope::Call(EnvelopeCall { route, call, part, command: id, params: command.encoded() }) };
    let result = |route: u64, call: u64| Envelope::Result(EnvelopeResult { route, call, outcome: Outcome::Ok(Vec::new()) });
    let launches = || Command::Chat(command::Chat::Launches(messages::api::ChatLaunchesParams {}));
    let close = || Command::Ssh(command::Ssh::Close(messages::api::SshRoute { route: 2, ..Default::default() }));
    let items = || vec![(true, Some(call(2, 1, launches()))), (false, Some(result(2, 1))), (true, Some(call(0, 2, barrier("Test.swift:1")))),
        (false, Some(result(0, 2))), (true, Some(call(0, 3, close()))), (false, Some(result(0, 3))), (false, None)];
    let mut peer = captured(items());
    peer.start().unwrap();
    assert_eq!(peer.send(again(&call(0, 2, barrier("Test.swift:1")))).unwrap(), Vec::new(), "the step waits for the query");
    let answered = peer.send(again(&call(0, 3, close()))).unwrap();
    assert!(answered.iter().any(|e| matches!(e, Envelope::Result(r) if r.route == 0 && r.outcome == Outcome::Ok(Vec::new()))) && answered.len() == 2,
        "the route's close passes the query by: the close and the held step are answered: {answered:?}");
    peer.finish().unwrap();
    let mut peer = captured(items());
    peer.start().unwrap();
    for frame in [call(2, 1, launches()), call(0, 2, barrier("Test.swift:1")), call(0, 3, close())] { peer.send(again(&frame)).unwrap(); }
    peer.finish().unwrap();
}

/// A cancel the recording sent before anything came back for its request follows UI timing: a run sends it or not
/// (upstream's inert cancels). Unsent, it holds nothing; sent, it matches. Its request still holds what follows it.
#[test]
fn a_cancel_sent_before_any_answer_holds_nothing_when_unsent() {
    let call = |call: u64, command: Command| { let (part, id) = command.id(); Envelope::Call(EnvelopeCall { route: 0, call, part, command: id, params: command.encoded() }) };
    let result = |call: u64| Envelope::Result(EnvelopeResult { route: 0, call, outcome: Outcome::Ok(Vec::new()) });
    let launches = || Command::Chat(command::Chat::Launches(messages::api::ChatLaunchesParams {}));
    let links = || Command::Local(command::Local::Links(messages::api::LocalLinksParams { debug: false }));
    let items = || vec![(true, Some(call(1, launches()))), (true, Some(Envelope::Cancel(messages::api::EnvelopeCancel { route: 0, call: 1 }))),
        (true, Some(call(2, links()))), (false, Some(result(2))), (false, None)];
    let mut peer = captured(items());
    peer.start().unwrap();
    assert_eq!(peer.send(again(&call(1, launches()))).unwrap(), Vec::new());
    assert_eq!(peer.send(again(&call(2, links()))).unwrap().len(), 1, "unsent, the cancel holds back nothing");
    peer.finish().unwrap();
    let mut peer = captured(items());
    peer.start().unwrap();
    for frame in [call(1, launches()), Envelope::Cancel(messages::api::EnvelopeCancel { route: 0, call: 1 }), call(2, links())] { peer.send(again(&frame)).unwrap(); }
    peer.finish().unwrap();
}

/// Objects nothing tells apart (equal opens, answered alike) pair by what the app does with them: one closed before
/// a step is the one the recording closed there, not one the recording closes later; the step is answered at once.
#[test]
fn objects_nothing_tells_apart_pair_by_what_comes_first() {
    let call = |call: u64, command: Command| { let (part, id) = command.id(); Envelope::Call(EnvelopeCall { route: 0, call, part, command: id, params: command.encoded() }) };
    let result = |call: u64| Envelope::Result(EnvelopeResult { route: 0, call, outcome: Outcome::Ok(Vec::new()) });
    let open = |object: u32| Command::Chat(command::Chat::Open(messages::api::ChatOpenParams { object, key: messages::api::ChatKey::List }));
    let close = |object: u32| Command::Chat(command::Chat::Close(messages::api::ChatCloseParams { object }));
    let mut items = Vec::new();
    for (number, command) in [(1, open(10)), (2, open(11)), (3, open(12)), (4, close(11)), (5, barrier("source.swift:1")), (6, close(10)), (7, close(12))] {
        items.extend([(true, Some(call(number, command))), (false, Some(result(number)))]);
    }
    items.push((false, None));
    let mut peer = captured(items);
    peer.start().unwrap();
    for frame in [call(1, open(10)), call(2, open(11)), call(3, open(12)), call(4, close(12))] { assert_eq!(peer.send(again(&frame)).unwrap().len(), 1) }
    assert_eq!(peer.send(again(&call(5, barrier("source.swift:1")))).unwrap().len(), 1, "the step waits on no close");
    for frame in [call(6, close(10)), call(7, close(11))] { assert_eq!(peer.send(again(&frame)).unwrap().len(), 1) }
    peer.finish().unwrap();
}

/// The app's independent work sent before the helper frames it followed in the recording (its own concurrency: a key
/// typed while an integration's setup is still to go, a pane's occlusion once its id is known): each such frame takes
/// the recorded answer of the frame it matches later in the link, and the helper's frames come back as recorded.

/// A recorded state report the app never sends (its UI had no reason to make it in this run) holds nothing back: every
/// other frame of the link is answered as recorded and every helper frame comes, but that call's result.

/// A focus the app has not sent yet holds the helper's frames recorded after it (its effect: the tree that names the pane
/// it selected; TmuxEdgeCaseTests testInitialFocus...); sending it lets them go.
#[test]
fn a_focus_holds_the_helper_frames_after_it_until_the_app_sends_it() {
    let focus = Command::Mux(command::Mux::Focus(messages::api::MuxFocusParams { pane: Some(10) }));
    let (part, id) = focus.id();
    let call = Envelope::Call(EnvelopeCall { route: 0, call: 1, part, command: id, params: focus.encoded() });
    let update = Notify::Git(messages::api::notify::Git::State(messages::api::GitUpdate { object: 1, version: 1, state: None, error: None }));
    let (part, notify) = update.id();
    let state = Envelope::Notify(EnvelopeNotify { route: 0, part, notify, data: update.encoded() });
    let result = |number: u64| Envelope::Result(EnvelopeResult { route: 0, call: number, outcome: Outcome::Ok(Vec::new()) });
    let mut peer = captured(vec![(true, Some(call.clone())), (false, Some(state.clone())), (false, Some(result(1))), (false, None)]);
    assert_eq!(peer.start().unwrap(), Vec::new(), "the state after the focus waits for it");
    assert_eq!(peer.send(again(&call)).unwrap(), vec![result(1 + u64::from(SHIFT)), state]);
}

/// A close the app has not sent when its step waits (a view still on screen in this run, gone in the recording's:
/// SSHReconnectIntegrationTests under a full run's load) holds the step only until the app is quiet; a later close of
/// the app's is still answered.
#[test]
fn a_close_the_app_has_not_sent_holds_its_step_until_the_app_is_quiet() {
    let call = |number: u64, command: Command| { let (part, id) = command.id(); Envelope::Call(EnvelopeCall { route: 0, call: number, part, command: id, params: command.encoded() }) };
    let result = |number: u64| Envelope::Result(EnvelopeResult { route: 0, call: number, outcome: Outcome::Ok(Vec::new()) });
    let open = Command::Chat(command::Chat::Open(messages::api::ChatOpenParams { object: 7, key: messages::api::ChatKey::List }));
    let close = Command::Chat(command::Chat::Close(messages::api::ChatCloseParams { object: 7 }));
    let step = barrier("views.swift:1");
    let mut items = Vec::new();
    for (number, command) in [(1, open.clone()), (2, close.clone()), (3, step.clone())] { items.extend([(true, Some(call(number, command))), (false, Some(result(number)))]); }
    items.push((false, None));
    let mut peer = captured(items);
    assert_eq!(peer.start().unwrap(), Vec::new());
    assert_eq!(peer.send(again(&call(1, open))).unwrap(), vec![result(1 + u64::from(SHIFT))]);
    assert_eq!(peer.send(again(&call(3, step))).unwrap(), Vec::new(), "the step waits for the close");
    assert_eq!(peer.quiet().unwrap(), vec![result(3 + u64::from(SHIFT))]);
    assert_eq!(peer.send(again(&call(2, close))).unwrap(), vec![result(2 + u64::from(SHIFT))], "a late close is answered");
}

/// A keyed change (a detach) whose answer the recording has after what the app did meanwhile is answered there, not
/// when the app sends it: TmuxEdgeCaseTests testRestoreAllKeepsOtherServersPendingEntry... (the restore of a stopped
/// server's pane is answered after the test let the server go).
#[test]
fn a_keyed_changes_answer_comes_where_the_recording_has_it() {
    let call = |number: u64, command: Command| { let (part, id) = command.id(); Envelope::Call(EnvelopeCall { route: 0, call: number, part, command: id, params: command.encoded() }) };
    let result = |number: u64| Envelope::Result(EnvelopeResult { route: 0, call: number, outcome: Outcome::Ok(Vec::new()) });
    let detach = Command::Mux(command::Mux::Detach(messages::api::MuxDetachParams { node: 21, detached: false }));
    let open = Command::Chat(command::Chat::Open(messages::api::ChatOpenParams { object: 10, key: messages::api::ChatKey::List }));
    let items = vec![(true, Some(call(1, detach.clone()))), (true, Some(call(2, open.clone()))), (false, Some(result(2))), (false, Some(result(1))), (false, None)];
    let mut peer = captured(items);
    assert_eq!(peer.start().unwrap(), Vec::new());
    assert_eq!(peer.send(again(&call(1, detach))).unwrap(), Vec::new(), "the detach waits for what the app does before its answer");
    assert_eq!(peer.send(again(&call(2, open))).unwrap(), vec![result(2 + u64::from(SHIFT)), result(1 + u64::from(SHIFT))]);
}

/// A subscription the app never opened by a later step, whose object the recording closed before that step
/// (TabCloseSelectionTests testNativeCloseSelection: a tab closed before its chat list was asked for), is passed by with
/// its object's lifetime; one the recording still has open at the step may be opened yet (a view appearing after the
/// step: TmuxEdgeCaseTests' origin pane), so the step waits for it, until the app sat quiet without it.
#[test]
fn a_subscription_never_opened_by_a_later_step_is_passed_with_its_lifetime() {
    let call = |number: u64, command: Command| { let (part, id) = command.id(); Envelope::Call(EnvelopeCall { route: 0, call: number, part, command: id, params: command.encoded() }) };
    let result = |number: u64| Envelope::Result(EnvelopeResult { route: 0, call: number, outcome: Outcome::Ok(Vec::new()) });
    let open = Command::Chat(command::Chat::Open(messages::api::ChatOpenParams { object: 7, key: messages::api::ChatKey::List }));
    let close = Command::Chat(command::Chat::Close(messages::api::ChatCloseParams { object: 7 }));
    let step = barrier("tabs.swift:1");
    for over in [true, false] {
        let order = if over { [(1, open.clone()), (2, close.clone()), (3, step.clone())] } else { [(1, open.clone()), (2, step.clone()), (3, close.clone())] };
        let at = if over { 3 } else { 2 };
        let mut items = Vec::new();
        for (number, command) in order { items.extend([(true, Some(call(number, command))), (false, Some(result(number)))]); }
        items.push((false, None));
        let mut peer = captured(items);
        assert_eq!(peer.start().unwrap(), Vec::new());
        let answered = peer.send(again(&call(at, step.clone()))).unwrap();
        assert_eq!(answered, if over { vec![result(at + u64::from(SHIFT))] } else { Vec::new() }, "over={over}");
        // Still open at the step: once the app sat quiet (its view never appeared), it goes too and the step is answered.
        if !over { assert_eq!(peer.quiet().unwrap(), vec![result(at + u64::from(SHIFT))]) }
    }
}

/// A keyed command that is no state report (a claim, a rename, a detach: a change the helper's frames after it follow)
/// holds those frames as a strict call does: held back, none of the helper's own frames recorded after it (its
/// notifications; the app's other calls still get their answers) comes before it; sent, the link goes on as recorded.

/// An action's System call (a write, a signal, a fixture's command) holds the helper's frames recorded after it, as any
/// app call does (the transcript listing the app's write made comes only after the write); an observation holds nothing.

/// A cancel the app sent in the same turn as its call (teardown cancelling an open): the call's answer comes only
/// after the cancel, as the recording had it, so the app drops it (spec "How protocol works?") instead of owning what it opened.

/// A same-turn cancel the app does not send while it waits for its call's answer (TmuxPresentationTests
/// testSplitCreationPreservesTheOriginalWindow: a close the recording's UI cancelled at once) holds that answer only until
/// the app is quiet: then the call went on uncancelled and gets its answer.

/// The app's frames of a recorded link as it numbers them again.
fn app(frames: &[Frame]) -> Vec<Envelope> { frames.iter().filter(|f| f.read).filter_map(|f| f.envelope.as_ref().map(again)).collect() }

/// A journal row comes at its recorded place: the helper's frames recorded after it (the stats notifications after a
/// step's row, as a fixture command's effects after it at TmuxEdgeCase :861) come only once the app echoed it.

/// An ask of the app's journal: its open with `ticket` and its row (`value` as the app's echo carries it), numbered
/// `call` and the next.
fn ask(call: u64, ticket: u64, kind: &str, input: Vec<u8>, poll: bool) -> [Envelope; 2] {
    let call_ = |call, part, command, params| Envelope::Call(EnvelopeCall { route: 0, call, part, command, params });
    [call_(call, commands::SystemOpen::PART, commands::SystemOpen::ID, messages::api::SystemOpenParams { ticket, kind: kind.into(), input, poll }.encoded()),
     call_(call + 1, commands::SystemAnswer::PART, commands::SystemAnswer::ID, messages::api::SystemAnswerParams { ticket, value: Vec::new() }.encoded())]
}

/// Observations (what the OS reports about state others change, asked as often as the app polls) never hold anything
/// back: the app asking fewer or more times than the recording did gets, each time, the newest recorded answer before
/// where the replay is; the step after them comes as recorded.

/// Work the recording never saw begin: a wait past the recording (a timer loop going on) gets an `unrecorded` row (the
/// app's wait never wakes, its other unseen work fails to its caller); one that differs from a recorded one still to
/// come is a divergence naming it.

/// A lifetime's inputs read while a test's check ran (its step's window: mark..end) are not held for the test's step: a
/// lifetime is its own stream (spec "Mosh"), each input coming once the app took the one before it; a failed
/// check (system.advance) frees nothing more.

/// A waiting test's check gets its own I/O as recorded, and so does every other lifetime: no step's window holds
/// inputs (a lifetime is its own stream, spec "Mosh"); each lifetime's rows come in its own order, the step's
/// answer once the test reached it.

/// A case of two helper processes (the case's own, and the one its teardown's rows started): system.rows gives what the
/// app needs before any I/O, the journal's seed and its made ids, and each start replays its own link, its journal rows
/// among its frames.

/// Every app link of a corpus run again: DISPATCH_PEER_CORPUS names the folder (a capture run's, recursively).
#[test]
#[ignore = "a corpus outside the tree: DISPATCH_PEER_CORPUS"]
fn every_link_of_a_corpus_replays() {
    let root = PathBuf::from(std::env::var_os("DISPATCH_PEER_CORPUS").expect("DISPATCH_PEER_CORPUS"));
    let mut links = Vec::new();
    let mut folders = vec![root];
    for _ in 0.. {
        let Some(folder) = folders.pop() else { break };
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() { folders.push(path) } else if path.file_name().unwrap().to_str().unwrap().ends_with("-0.rpl.zst") && path.file_name().unwrap().to_str().unwrap().starts_with("link-") { links.push(path) }
        }
    }
    links.sort();
    let mut failed = Vec::new();
    for link in &links {
        match replay(link) {
            Ok((sent, recorded)) if sorted(sent.clone()) == sorted(recorded.clone()) => {}
            Ok((sent, recorded)) => {
                let (a, b) = (sorted(sent.clone()), sorted(recorded.clone()));
                let at = a.iter().zip(&b).position(|(x, y)| x != y);
                failed.push(format!("{}: {} sent, {} recorded, first differing at {at:?}: {:?} / {:?}", link.display(), sent.len(), recorded.len(),
                    at.map(|i| format!("{:?}", a[i]).chars().take(300).collect::<String>()), at.map(|i| format!("{:?}", b[i]).chars().take(300).collect::<String>())))
            }
            Err(error) => failed.push(format!("{}: {error}", link.display())),
        }
    }
    println!("{} links, {} failed", links.len(), failed.len());
    for f in &failed { println!("{f}") }
    assert!(failed.is_empty());
}

/// A state report's run ends on whatever the app's UI reported last (its timing, which a replay does not reproduce):
/// the recording's last mux.show of a pane sent with the other `shown` still replays the link. A keyed command that is
/// no report (its value is a change the helper acted on) still has to end on the recorded value.

/// An in-memory link recording and the app's calls, renumbered as on another run. These commands have no result data.
fn recording(commands: &[Command]) -> (Peer, Vec<Envelope>, Vec<Envelope>) {
    let (mut items, mut app, mut replies) = (Vec::new(), Vec::new(), Vec::new());
    for (n, command) in commands.iter().enumerate() {
        let (part, id) = command.id();
        let call = Envelope::Call(EnvelopeCall { route: 0, call: n as u64 + 1, part, command: id, params: command.encoded() });
        let reply = Envelope::Result(EnvelopeResult { route: 0, call: n as u64 + 1, outcome: Outcome::Ok(Vec::new()) });
        app.push(again(&call));
        replies.push(Envelope::Result(EnvelopeResult { route: 0, call: n as u64 + 1 + u64::from(SHIFT), outcome: Outcome::Ok(Vec::new()) }));
        items.extend([(true, Some(call)), (false, Some(reply))]);
    }
    items.push((false, None));
    (captured(items), app, replies)
}

/// Binary link frames, including the close: the capture writer and reader keep the same masks as a real recording.
fn captured(items: Vec<(bool, Option<Envelope>)>) -> Peer { captured_with(items, Vec::new()) }

/// `captured` with its journal rows (one per journal frame, in order).
fn captured_with(items: Vec<(bool, Option<Envelope>)>, rows: Vec<(SystemRow, u64)>) -> Peer {
    let mut writer = captures::Writer::new(Vec::new()).unwrap();
    writer.push(&Entry { stream: "link".into(), clock: 0, event: Event::Open(captures::Open { kind: captures::Kind::FRAMES, ..Default::default() }), error: None }).unwrap();
    for (read, envelope) in &items {
        let entry = envelope.as_ref().map_or(Entry { stream: "link".into(), clock: 0, event: Event::Close, error: None }, |e| frame(*read, e));
        writer.push(&entry).unwrap();
    }
    let bytes = writer.finish().unwrap();
    let mut reader = Reader::new(bytes.as_slice(), captures::LIMIT).unwrap();
    reader.expected().unwrap().unwrap();
    let frames = items.into_iter().map(|(read, envelope)| Frame { expected: reader.expected().unwrap().unwrap(), read, envelope, done: false, folded: 0, adopted: false }).collect();
    // As a link is read: an operation's start and outcome are one call.
    Peer::new(super::paired(frames), rows)
}

fn barrier(name: &str) -> Command { Command::System(command::System::Step(messages::api::SystemStepParams { name: name.into() })) }

/// Source locations are diagnostic labels: moving lines keeps the same ordered barrier and its answer.
#[test]
fn a_barriers_source_line_can_move() {
    let close = Command::System(command::System::Close(messages::api::SystemFinishParams {}));
    for name in ["source.swift:19", "source.swift:1900"] {
        let (mut peer, mut app, expected) = recording(&[barrier("source.swift:16"), barrier("teardown"), close.clone()]);
        let Envelope::Call(call) = &mut app[0] else { unreachable!() };
        call.params = messages::api::SystemStepParams { name: name.into() }.encoded();
        let mut sent = peer.start().unwrap();
        for envelope in app { sent.extend(peer.send(envelope).unwrap()); }
        assert_eq!((sent, peer.finish().map_err(|e| e.to_string())), (expected, Ok(())));
    }
}

/// A different file or named step, missing/extra barriers, and omitted work still diverge; a held step waits for work.
#[test]
fn barriers_keep_their_order_count_and_required_work() {
    let close = Command::System(command::System::Close(messages::api::SystemFinishParams {}));
    for (recorded, name) in [("source.swift:16", "other.swift:19"), ("source.swift:16", "source.swift:"), ("source.swift:16", "source.swift:next"),
        ("source.swift:16", "teardown"), ("teardown:16", "teardown:19"), ("teardown", "teardown:19")] {
        let (mut peer, mut app, _) = recording(&[barrier(recorded), barrier("teardown"), close.clone()]);
        let Envelope::Call(call) = &mut app[0] else { unreachable!() };
        call.params = messages::api::SystemStepParams { name: name.into() }.encoded();
        peer.start().unwrap();
        assert!(peer.send(app.remove(0)).is_err(), "changed or reordered barrier: {name}");
    }
    let work = Command::Mux(command::Mux::Claim(messages::api::MuxClaimParams { enabled: true, ..Default::default() }));
    let (mut peer, app, expected) = recording(&[work, barrier("source.swift:16"), close.clone()]);
    assert_eq!(peer.start().unwrap(), Vec::new());
    assert_eq!(peer.send(app[1].clone()).unwrap(), Vec::new());
    assert_eq!(peer.send(app[0].clone()).unwrap(), expected[..2]);
    assert_eq!(peer.send(app[2].clone()).unwrap(), expected[2..]);
    peer.finish().unwrap();
    let (mut peer, app, _) = recording(&[Command::Mux(command::Mux::Claim(messages::api::MuxClaimParams { enabled: true, ..Default::default() })), barrier("source.swift:16"), close.clone()]);
    peer.start().unwrap();
    // The missing claim is itself a divergence before the missing step.
    assert!(peer.send(app[2].clone()).unwrap_err().to_string().contains("before call mux.claim"));
    for missing in [0, 1] {
        let (mut peer, app, _) = recording(&[barrier("source.swift:16"), barrier("teardown"), close.clone()]);
        peer.start().unwrap();
        for envelope in &app[..missing] { peer.send(envelope.clone()).unwrap(); }
        assert!(peer.send(app[2].clone()).unwrap_err().to_string().contains("closed before the recording did"));
    }
    let (mut peer, app, _) = recording(&[barrier("teardown"), close]);
    peer.start().unwrap();
    peer.send(app[0].clone()).unwrap();
    let mut extra = app[0].clone();
    if let Envelope::Call(call) = &mut extra { call.call += 10; }
    assert!(peer.send(extra).is_err());
}

/// Login questions refer to the app's opening call in its new number space; a missing handler's unsupported answer
/// remains different from the recorded answer. Both directions may use the same call number independently.
#[test]
fn login_questions_follow_the_replayed_opening_calls() {
    use messages::api::{PermissionDecision, PermissionRequest, SshOpenParams, SshPasswordParams, SshPasswordResult, SshRoute, SshTrustDecision, SshTrustParams};
    let mut trust = Vec::new();
    commands::SshTrust::write_result(&SshTrustDecision::Trust(Default::default()), &mut trust);
    let questions: [(fn(u64) -> Command, Outcome); 3] = [
        (|parent| Command::Permission(command::Permission::Ask(PermissionRequest { parent, ..Default::default() })),
            Outcome::Ok(PermissionDecision { capabilities: Some(vec!["file.read".into()]) }.encoded())),
        (|open| Command::Ssh(command::Ssh::Trust(SshTrustParams { open, ..Default::default() })),
            Outcome::Ok(trust)),
        (|open| Command::Ssh(command::Ssh::Password(SshPasswordParams { open, ..Default::default() })),
            Outcome::Ok(SshPasswordResult { password: None }.encoded())),
    ];
    let call = |number, command: Command| { let (part, id) = command.id(); Envelope::Call(EnvelopeCall { route: 0, call: number, part, command: id, params: command.encoded() }) };
    let result = |number, outcome| Envelope::Result(EnvelopeResult { route: 0, call: number, outcome });
    let opening = Command::Ssh(command::Ssh::Open(SshOpenParams { destination: "host".into(), ..Default::default() }));
    let opened = Outcome::Ok(SshRoute::default().encoded());
    let close = Command::System(command::System::Close(messages::api::SystemFinishParams {}));
    for (question, answer) in questions {
        let mut items = Vec::new();
        for n in [1, 2] {
            items.extend([(true, Some(call(n, opening.clone()))), (false, Some(call(n, question(n)))),
                (true, Some(result(n, answer.clone()))), (false, Some(result(n, opened.clone())))]);
        }
        items.extend([(true, Some(call(3, close.clone()))), (false, Some(result(3, Outcome::Ok(Vec::new())))), (false, None)]);
        for numbers in [[100, 200], [200, 100]] {
            let mut peer = captured(items.clone());
            assert_eq!(peer.start().unwrap(), Vec::new());
            for (n, number) in numbers.into_iter().enumerate() {
                assert_eq!(peer.send(call(number, opening.clone())).unwrap(), vec![call(n as u64 + 1, question(number))]);
                assert_eq!(peer.send(result(n as u64 + 1, answer.clone())).unwrap(), vec![result(number, opened.clone())]);
            }
            assert_eq!(peer.send(call(300, close.clone())).unwrap(), vec![result(300, Outcome::Ok(Vec::new()))]);
            peer.finish().unwrap();
        }
        let mut peer = captured(items);
        peer.start().unwrap();
        peer.send(call(100, opening.clone())).unwrap();
        assert!(peer.send(result(1, Outcome::Unsupported)).is_err());
    }
}

/// Typed SSH has no app ssh.open: its consent parent is zero. Only that declared sentinel may be absent;
/// a missing nonzero parent, or zero in a required trust/password reference, still fails.
#[test]
fn only_declared_call_sentinels_may_be_absent() {
    use messages::api::{PermissionRequest, SshTrustParams, SshPasswordParams};
    for (question, absent) in [
        (Command::Permission(command::Permission::Ask(PermissionRequest { parent: 0, ..Default::default() })), true),
        (Command::Permission(command::Permission::Ask(PermissionRequest { parent: 7, ..Default::default() })), false),
        (Command::Ssh(command::Ssh::Trust(SshTrustParams { open: 0, ..Default::default() })), false),
        (Command::Ssh(command::Ssh::Password(SshPasswordParams { open: 0, ..Default::default() })), false),
    ] {
        let (part, command) = question.id();
        let envelope = Envelope::Call(EnvelopeCall { route: 0, call: 1, part, command, params: question.encoded() });
        let mut peer = captured(vec![(false, Some(envelope.clone())), (false, None)]);
        if absent { assert_eq!(peer.start().unwrap(), vec![envelope]); }
        else { assert!(peer.start().unwrap_err().to_string().contains("names a call or object the app did not make")); }
    }
}

/// Observations can be asked fewer or more times; actions and effects still hold the following barrier.
#[test]
fn observations_do_not_hold_barriers_but_actions_and_effects_do() {
    for (kind, optional) in [("observe.probe", true), ("command", false)] {
        for asked in 0..=3_u64 {
            for effect in [false, true] {
                let value = messages::api::SystemValue::default();
                let poll = Command::System(command::System::Call(SystemCallParams { kind: kind.into(), result: Some(value.clone()), ..Default::default() }));
                let mut commands = vec![poll.clone(), poll];
                if effect { commands.push(Command::Mux(command::Mux::Claim(messages::api::MuxClaimParams { enabled: true, ..Default::default() }))); }
                commands.extend([barrier("probe.swift:1"), Command::System(command::System::Close(messages::api::SystemFinishParams {}))]);
                let (mut items, mut app) = (Vec::new(), Vec::new());
                for (index, command) in commands.iter().enumerate() {
                    let (part, id) = command.id();
                    let call = Envelope::Call(EnvelopeCall { route: 0, call: index as u64 + 1, part, command: id, params: command.encoded() });
                    let outcome = Outcome::Ok(if index < 2 { SystemCall::default().encoded() } else { Vec::new() });
                    items.extend([(true, Some(call.clone())), (false, Some(Envelope::Result(EnvelopeResult { route: 0, call: index as u64 + 1, outcome })))]);
                    app.push(again(&call));
                }
                items.push((false, None));
                let mut peer = captured(items);
                assert_eq!(peer.start().unwrap(), Vec::new());
                let answer = |number| Envelope::Result(EnvelopeResult { route: 0, call: number, outcome: Outcome::Ok(SystemCall { result: Some(value.clone()), ..Default::default() }.encoded()) });
                let poll = |index| {
                    let mut call = app[0].clone();
                    if let Envelope::Call(c) = &mut call {
                        c.call = FRESH + index;
                        let mut p = SystemCallParams::decode(&c.params).unwrap();
                        p.at = Some(index); p.result = None; c.params = p.encoded();
                    }
                    call
                };
                for index in 0..asked { assert_eq!(peer.send(poll(index)).unwrap(), vec![answer(FRESH + index)]); }
                let step = commands.len() - 2;
                let done = Envelope::Result(EnvelopeResult { route: 0, call: step as u64 + 1 + u64::from(SHIFT), outcome: Outcome::Ok(Vec::new()) });
                let ready = optional || asked >= 2;
                assert_eq!(peer.send(app[step].clone()).unwrap(), if ready && !effect { vec![done.clone()] } else { Vec::new() }, "{kind}, asked={asked}, effect={effect}");
                if effect {
                    let result = Envelope::Result(EnvelopeResult { route: 0, call: 3 + u64::from(SHIFT), outcome: Outcome::Ok(Vec::new()) });
                    assert_eq!(peer.send(app[2].clone()).unwrap(), if ready { vec![result, done.clone()] } else { vec![result] });
                }
                if !ready {
                    for index in asked..2 { assert_eq!(peer.send(poll(index)).unwrap(), if index == 1 { vec![answer(FRESH + index), done.clone()] } else { vec![answer(FRESH + index)] }); }
                }
                let close = commands.len() - 1;
                assert_eq!(peer.send(app[close].clone()).unwrap(), vec![Envelope::Result(EnvelopeResult { route: 0, call: close as u64 + 1 + u64::from(SHIFT), outcome: Outcome::Ok(Vec::new()) })]);
                peer.finish().unwrap();
            }
        }
    }
}

/// A test's reads see the state as of its next step: a poll loop asking more often than the recording did repeats the
/// last answer recorded before the step, never one recorded after it; one asking fewer times reads, after the step, what
/// the recording saw after it, never an answer recorded inside the loop.
#[test]
fn observations_are_answered_between_the_tests_steps() {
    let value = |n: u64| messages::api::SystemValue { nodes: vec![messages::api::SystemNode { kind: messages::api::SystemKind::UNSIGNED, number: Some(n), ..Default::default() }] };
    let probe = |n| Command::System(command::System::Call(SystemCallParams { kind: "observe.probe".into(), result: Some(value(n)), ..Default::default() }));
    let close = Command::System(command::System::Close(messages::api::SystemFinishParams {}));
    // Loop one asks 1, 2 then steps; loop two asks 3, 4, 5 then steps; the test then reads 6.
    let commands = [probe(1), probe(2), barrier("probe.swift:1"), probe(3), probe(4), probe(5), barrier("probe.swift:2"), probe(6), close];
    let (mut items, mut app) = (Vec::new(), Vec::new());
    for (index, command) in commands.iter().enumerate() {
        let (part, id) = command.id();
        let call = Envelope::Call(EnvelopeCall { route: 0, call: index as u64 + 1, part, command: id, params: command.encoded() });
        let outcome = Outcome::Ok(if matches!(command, Command::System(command::System::Call(_))) { SystemCall::default().encoded() } else { Vec::new() });
        items.extend([(true, Some(call.clone())), (false, Some(Envelope::Result(EnvelopeResult { route: 0, call: index as u64 + 1, outcome })))]);
        app.push(again(&call));
    }
    items.push((false, None));
    let mut peer = captured(items);
    assert_eq!(peer.start().unwrap(), Vec::new());
    let (mut number, mut at) = (0, 0);
    let mut ask = |peer: &mut Peer| {
        let mut call = app[0].clone();
        if let Envelope::Call(c) = &mut call {
            c.call = FRESH + number;
            let mut p = SystemCallParams::decode(&c.params).unwrap();
            p.at = Some(at); p.result = None; c.params = p.encoded();
        }
        let out = peer.send(call).unwrap();
        let [Envelope::Result(EnvelopeResult { outcome: Outcome::Ok(answer), .. })] = out.as_slice() else { panic!("{out:?}") };
        (number, at) = (number + 1, at + 1);
        SystemCall::decode(answer).unwrap().result.and_then(|v| v.nodes.first().and_then(|n| n.number))
    };
    let step = |peer: &mut Peer, index: usize| assert_eq!(peer.send(app[index].clone()).unwrap(),
        vec![Envelope::Result(EnvelopeResult { route: 0, call: index as u64 + 1 + u64::from(SHIFT), outcome: Outcome::Ok(Vec::new()) })]);
    // Loop one asks four times: past 2 it reads 2 again, not loop two's.
    assert_eq!((0..4).map(|_| ask(&mut peer)).collect::<Vec<_>>(), [Some(1), Some(2), Some(2), Some(2)]);
    step(&mut peer, 2);
    // Loop two asks once: after its step the read is 6, not 4.
    assert_eq!(ask(&mut peer), Some(3));
    step(&mut peer, 6);
    assert_eq!(ask(&mut peer), Some(6));
    assert_eq!(peer.send(app[8].clone()).unwrap(), vec![Envelope::Result(EnvelopeResult { route: 0, call: 9 + u64::from(SHIFT), outcome: Outcome::Ok(Vec::new()) })]);
    peer.finish().unwrap();
}

/// An operation's outcome the app sent on its next helper (the operation ended the helper that took its start) is the
/// start's answer: the replay's ask at the start's place gets it, and on the later link it holds nothing back.
#[test]
fn an_outcome_recorded_on_the_next_helper_answers_its_start() {
    let value = |n: u64| messages::api::SystemValue { nodes: vec![messages::api::SystemNode { kind: messages::api::SystemKind::UNSIGNED, number: Some(n), ..Default::default() }] };
    let start = SystemCallParams { kind: "signal".into(), value: Some(value(9)), operation: Some(4), ..Default::default() };
    let outcome = SystemCallParams { result: Some(value(0)), ..start.clone() };
    let mut streams: super::Streams = BTreeMap::new();
    let key = super::stream(&start);
    streams.insert(key.clone(), vec![(start.clone(), Some(7)), (outcome.clone(), None)]);
    super::adopt(&mut streams);
    assert_eq!(streams[&key], vec![(SystemCallParams { result: Some(value(0)), ..start.clone() }, Some(7))]);
    // What the app counts its operations against has it once.
    let mut values = vec![start.clone(), outcome.clone()];
    super::adopted_into(&mut values, |p| p);
    assert_eq!(values, vec![SystemCallParams { result: Some(value(0)), ..start.clone() }]);
    // On the later link the outcome is not the app's to send: the step after it goes without it.
    let call = |n: u64, command: Command| { let (part, id) = command.id(); Envelope::Call(EnvelopeCall { route: 0, call: n, part, command: id, params: command.encoded() }) };
    let ok = |n: u64, value: Vec<u8>| Envelope::Result(EnvelopeResult { route: 0, call: n, outcome: Outcome::Ok(value) });
    let mut peer = captured(vec![
        (true, Some(call(1, Command::System(command::System::Call(outcome))))), (false, Some(ok(1, SystemCall::default().encoded()))),
        (true, Some(call(2, barrier("probe.swift:1")))), (false, Some(ok(2, Vec::new()))),
        (false, None),
    ]);
    assert_eq!(peer.start().unwrap(), Vec::new());
    assert_eq!(peer.send(again(&call(2, barrier("probe.swift:1")))).unwrap(), vec![ok(2 + u64::from(SHIFT), Vec::new())]);
}

/// An outcome the app sent again on its next helper after the one that ended had already written it (the ack was lost
/// with the helper: AppReplay Outbox.deliver sends it again) is the same operation's, answered already: it is no answer
/// of its own, so the app's next operation of that stream gets its own recorded outcome. PaneTests
/// testALocalHelperThatKeepsEndingIsShownAsFailed: pgrep op 2131's outcome on link-59842 and again on link-59850; the
/// third pgrep (op 2133) got op 2131's pid, killed a helper already gone and waited at PaneTests.swift:96.
#[test]
fn an_outcome_sent_again_on_the_next_helper_answers_nothing_else() {
    let value = |n: u64| messages::api::SystemValue { nodes: vec![messages::api::SystemNode { kind: messages::api::SystemKind::UNSIGNED, number: Some(n), ..Default::default() }] };
    let pgrep = |operation: u64| SystemCallParams { kind: "process.run".into(), value: Some(value(3)), operation: Some(operation), ..Default::default() };
    let done = |operation: u64, pid: u64| SystemCallParams { result: Some(value(pid)), ..pgrep(operation) };
    let key = super::stream(&pgrep(1));
    // Link 1: op 1 start and outcome (one call once read). Link 2: op 1's outcome again, op 2 start, op 2 outcome.
    let mut streams: super::Streams = BTreeMap::new();
    streams.insert(key.clone(), vec![(done(1, 41), None), (done(1, 41), Some(0)), (pgrep(2), Some(1)), (done(2, 42), Some(2))]);
    super::adopt(&mut streams);
    assert_eq!(streams[&key], vec![(done(1, 41), None), (done(2, 42), Some(1))], "the app's second ask gets op 2's pid");
    let mut values = vec![done(1, 41), done(1, 41), pgrep(2), done(2, 42)];
    super::adopted_into(&mut values, |p| p);
    assert_eq!(values, vec![done(1, 41), done(2, 42)]);
}

/// A lifetime's row the world gave after an act of the app's (a file it wrote, then read by its mailbox) comes once the
/// app did that act, never at the lifetime's open (upstream: an `in.` row once the acts owed before it were consumed).
#[test]
fn a_lifetimes_row_after_an_act_waits_for_the_act() {
    let call = |n: u64, command: Command| { let (part, id) = command.id(); Envelope::Call(EnvelopeCall { route: 0, call: n, part, command: id, params: command.encoded() }) };
    let ok = |n: u64, value: Vec<u8>| Envelope::Result(EnvelopeResult { route: 0, call: n, outcome: Outcome::Ok(value) });
    let opened = SystemOpenParams { ticket: 1, kind: "open.launch.mailbox".into(), input: vec![1], poll: false };
    let file = SystemEventParams { ticket: 1, kind: "in.file".into(), value: vec![2] };
    // An operation: its start, then its outcome (one call once read).
    let write = SystemCallParams { kind: "file.write".into(), value: Some(Default::default()), operation: Some(5), ..Default::default() };
    let (open, start, outcome, input) = (call(1, Command::System(command::System::Open(opened.clone()))), call(2, Command::System(command::System::Call(write.clone()))),
        call(3, Command::System(command::System::Call(SystemCallParams { result: Some(Default::default()), ..write.clone() }))),
        call(4, Command::System(command::System::Input(file.clone()))));
    let mut peer = captured_with(vec![
        (true, Some(open.clone())), (false, Some(ok(1, Vec::new()))),
        (true, Some(start)), (false, Some(ok(2, SystemCall::default().encoded()))),
        (true, Some(outcome)), (false, Some(ok(3, SystemCall::default().encoded()))),
        (true, Some(input)), (false, Some(ok(4, Vec::new()))),
        (false, None),
    ], vec![(SystemRow::Open(opened), 0), (SystemRow::Input(file.clone()), 0)]);
    let rows = |out: &[Envelope]| out.iter().filter(|e| matches!(e, Envelope::Notify(_))).count();
    assert_eq!(peer.start().unwrap(), Vec::new());
    let out = peer.send(again(&open)).unwrap();
    assert_eq!(rows(&out), 0, "the row waits for the write: {out:?}");
    let asked = call(FRESH, Command::System(command::System::Call(SystemCallParams { at: Some(0), operation: None, ..write })));
    let out = peer.send(asked).unwrap();
    assert_eq!(rows(&out), 1, "the write done, the row comes: {out:?}");
}

/// An operation the recording took on this helper that the app asked of the helper before it (still current in this
/// run): the app's note at this start (`replay.asked`, how often it asked each stream) says it was done, so it holds
/// nothing here.
#[test]
fn an_operation_asked_of_the_helper_before_holds_nothing() {
    use messages::value::{bytes, list, map, text, unsigned};
    let call = |n: u64, command: Command| { let (part, id) = command.id(); Envelope::Call(EnvelopeCall { route: 0, call: n, part, command: id, params: command.encoded() }) };
    let ok = |n: u64, value: Vec<u8>| Envelope::Result(EnvelopeResult { route: 0, call: n, outcome: Outcome::Ok(value) });
    let ready = SystemCallParams { kind: "fixture.ssh.ready".into(), value: Some(text("hs")), result: Some(unsigned(1)), ..Default::default() };
    for noted in [false, true] {
        let mut peer = captured(vec![
            (true, Some(call(1, Command::System(command::System::Call(ready.clone()))))), (false, Some(ok(1, SystemCall::default().encoded()))),
            (true, Some(call(2, barrier("probe.swift:1")))), (false, Some(ok(2, Vec::new()))),
            (false, None),
        ]);
        assert_eq!(peer.start().unwrap(), Vec::new());
        if noted {
            let asked = list(vec![map(vec![("kind", text("fixture.ssh.ready")), ("input", bytes(&text("hs").encoded())), ("count", unsigned(1))])]);
            let note = call(FRESH, Command::System(command::System::Call(SystemCallParams { kind: "replay.asked".into(), value: Some(asked), ..Default::default() })));
            assert_eq!(peer.send(note).unwrap(), vec![ok(FRESH, SystemCall::default().encoded())]);
        }
        let step = peer.send(again(&call(2, barrier("probe.swift:1")))).unwrap();
        assert_eq!(step, if noted { vec![ok(2 + u64::from(SHIFT), Vec::new())] } else { Vec::new() }, "noted={noted}");
    }
}

/// A recorded case of the app's helper starts (folder `name`), opened as the app's replay opens it.

/// Source `start`'s recorded app frames sent again in order, the app taking each answer the peer gives (as
/// Case::release hands it over).

/// The input positions of source `start` whose recorded frame passes `pick` and that do not count as received.

/// A keyed run answers each of the app's calls with its recorded last outcome and sends none of the run's recorded
/// results itself: once the app has those answers, each such result's input position counts as received, whatever it
/// holds (a model list, an error). Otherwise every later input of its source waits forever: the replay stalls.

/// The app asks an observation as often as it polls (a check's attempts, a timer's rounds): the recording's count is no
/// obligation, so the answers' input positions count as received whether the app asked them or not.

/// A helper the app starts while a check waits was born inside that check's window in the recording (the window's
/// `before` lacks it, so it had received nothing there): it gets nothing until the window opens, as a helper the window
/// names gets nothing past its cut. ClaudeChatIntegrationTests/testQuitReturnsKeyboardFocusToShell: the app starts its
/// helper (source 1) inside the :56 window, before [] and after [source 1 received 0]; given that helper's answers early,
/// the app's :56 attempt saw them and the replay failed "check source existed after its captured birth".

/// A helper the recording bound only after a check had succeeded (that window names it nowhere) can bind before the
/// check's attempt in a replay: the app starts it concurrently with the test. It is then at its birth, nothing received
/// or applied, which is what the window's frontier says of a source it lacks (as Recording::caps reads it), and the
/// check goes on. TmuxEdgeCaseTests/testInterruptedTitleSequenceDoesNotHideLaterOutput: the :1043 window has before []
/// and after []; with source 1 bound before the attempt the replay failed "attempt names a source outside its
/// successful window".

/// A replay's helper is the peer, which starts at once; the recording's was a process. So the app can register a
/// helper before a check's attempt that the recording registered only after that check's step: the window names no such
/// source, which there had received nothing (as a window lacking a source caps it at nothing). The check goes on with
/// that source at nothing: its attempt, its wake and its echo. HostLinuxIntegrationTests/testLinuxIdentityAndCreationInPlainSSH
/// The recording registers source 1 after the :16 step; registered before the attempt, the replay failed
/// "attempt names a source outside its successful window".

/// Spec "Replays": a request's size is never compared (geometry follows drawing). A pane the app opens at another grid
/// than its recording's is the recorded open: its object and pane renamed as recorded, its grid the recording's.

/// Every receipt the app recorded with an application (its edge's source: how many helper frames it had received) names
/// the notify it applied, counted as the app counted when it recorded: the act outcomes paired() folds into their
/// starts included.

/// A cancel the app sent after the helper had written the answer, before the app heard it (upstream's inert: a cancel
/// of a request not heard back, 2dc162c9 AppReplay.swift:859-866): a run whose app heard the answer first never sends
/// it, and goes on.

/// The app's answer to a helper request the helper cancelled meanwhile (the two crossed: the recording has the cancel
/// and no answer): the helper ignores it (spec "How protocol works?": when cancelled but the other side still sends, it is ignored),
/// and the app goes on.

/// An application's end the app recorded on its link (a stdio case's edges) holds what the helper sent after it: that
/// comes once the replaying app reports an end having received that far (its receipt counts this run's frames). Notifies
/// a run got together it applies at once, newest wins: one end acknowledges every recorded end up to its receipt.

/// Without the run's ends, nothing the recording has after its first application end comes, however far the app goes.

/// Each lifetime gives its rows in its own order whatever another one does (spec "Mosh"): the app never takes
/// lifetime 1's first row, and the others' rows all come, each in its recorded order; lifetime 1's own come in theirs,
/// ahead of their echoes (the app's ticket takes them in order).

/// A call the app sent on a route the helper had already closed (its ssh.close answered), refused as "route N is not
/// open": it changed nothing on the helper, and whether the app sends it at all is its own timing (a pane bound to the
/// next pane closes its old object on the ended route, or knows the route ended and does not). A run that does not send
/// it is not held for it: the answers after it come.
fn envelope_of(app: &[(usize, Envelope)], index: usize) -> &Envelope { &app.iter().find(|(i, _)| *i == index).unwrap().1 }

/// The app sent a call (pty.open of its first tab) and, in the same turn, another (a new tab's mux.create); the helper
/// read both and answered the first before anything of the second. A run whose app waits for the first answer before it
/// sends the second (its test step waits for the first tab's view) gets that answer; what reflects the second (the tree
/// with both windows, its own answer) waits for it.
fn again_call(c: &EnvelopeCall) -> u64 { let Envelope::Call(c) = again(&Envelope::Call(c.clone())) else { unreachable!() }; c.call }

/// A helper start whose Git asks the app's test fixture (the helper's `--fixture-io`): the app opens a repository, the
/// helper asks the fixture what its `.git` is (`fixture/0`, its own connection), hears a folder and says what the
/// repository is; the app closes it. The capture, the app's frames, the helper's link frames and fixture request, the
/// fixture's answer, and the numbers of the app's calls (for `back`).
struct FixtureIo { capture: Vec<u8>, open: Envelope, close: Envelope, opened: Envelope, state: Envelope, closed: Envelope,
    request: Envelope, answer: Envelope, calls: BTreeMap<u64, (u16, u16)> }
const FIXTURE_ROOT: &str = "/dispatch-fixture/git";
fn fixture_io() -> FixtureIo {
    use messages::{api::{GitCloseParams, GitItem, GitKey, GitOpenParams, GitState, GitStateRepository, GitUpdate}, value::{bytes, map, unsigned}};
    let call = |call: u64, command: Command| { let (part, command_id) = command.id(); Envelope::Call(EnvelopeCall { route: 0, call, part, command: command_id, params: command.encoded() }) };
    let done = |call: u64, data: Vec<u8>| Envelope::Result(EnvelopeResult { route: 0, call, outcome: Outcome::Ok(data) });
    let open = call(1, Command::Git(command::Git::Open(GitOpenParams { object: 1, key: GitKey { root: format!("{FIXTURE_ROOT}/1/repo").into_bytes(), item: GitItem::Repository } })));
    let close = call(2, Command::Git(command::Git::Close(GitCloseParams { object: 1 })));
    let update = Notify::Git(messages::api::notify::Git::State(GitUpdate { object: 1, version: 1,
        state: Some(GitState::Repository(GitStateRepository { root: Some(b"/repo".to_vec()) })), error: None }));
    let (part, notify) = update.id();
    let state = Envelope::Notify(EnvelopeNotify { route: 0, part, notify, data: update.encoded() });
    let request = Envelope::Call(EnvelopeCall { route: 0, call: 1, part: commands::SystemCall::PART, command: commands::SystemCall::ID,
        params: SystemCallParams { kind: "metadata".into(), value: Some(map(vec![("root", bytes(format!("{FIXTURE_ROOT}/1/repo").as_bytes())),
            ("args", bytes(format!("{FIXTURE_ROOT}/1/repo/.git").as_bytes()))])), ..Default::default() }.encoded() });
    let answer = done(1, SystemCall { result: Some(unsigned(2)), ..Default::default() }.encoded());
    let (opened, closed) = (done(1, Vec::new()), done(2, Vec::new()));
    let mut writer = captures::Writer::new(Vec::new()).unwrap();
    let opening = |stream: &str, name: &[u8]| Entry { stream: stream.into(), clock: 0, error: None,
        event: Event::Open(captures::Open { kind: captures::Kind::FRAMES, name: name.to_vec(), pid: None }) };
    let fixture = |read: bool, envelope: &Envelope| Entry { stream: "fixture/0".into(), ..frame(read, envelope) };
    for entry in [opening("link", b"helper-%p.rpl.zst"), frame(true, &open), frame(false, &opened),
        opening("fixture/0", FIXTURE_ROOT.as_bytes()), fixture(false, &request), fixture(true, &answer),
        Entry { stream: "fixture/0".into(), clock: 0, event: Event::Close, error: None },
        frame(false, &state), frame(true, &close), frame(false, &closed), Entry { stream: "link".into(), clock: 0, event: Event::Close, error: None }] {
        writer.push(&entry).unwrap();
    }
    let calls = BTreeMap::from([(1, (commands::GitOpen::PART, commands::GitOpen::ID)), (2, (commands::GitClose::PART, commands::GitClose::ID))]);
    FixtureIo { capture: writer.finish().unwrap(), open, close, opened, state, closed, request, answer, calls }
}

/// The helper asked its fixture where the link was when it did, and said what it heard only after: a replay asks the
/// app's fixture there (not before the app's open), holds the helper's frames recorded after the answer until the app's
/// fixture gave it, and checks that answer against the recording.

/// replay-peer asks the app's own fixture socket (`--fixture-io`, as the helper's) what the helper asked it: the app's
/// fixture is called before the helper's frame that said what it answered reaches the app.
#[test]
fn replay_peer_asks_the_apps_fixture_before_what_followed_its_answer() {
    use std::io::{Read, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    let io = fixture_io();
    // A Unix socket's path is short (.cargo/config.toml: DISPATCH_TEST_ROOT).
    let root = std::env::var_os("DISPATCH_TEST_ROOT").map_or_else(std::env::temp_dir, PathBuf::from);
    let folder = root.join(format!("replay-fixture-io-{}", std::process::id()));
    let case = folder.join("case");
    std::fs::create_dir_all(&case).unwrap();
    std::fs::write(case.join("link-1-0.rpl.zst"), &io.capture).unwrap();
    let socket = folder.join("fixture");
    let listener = UnixListener::bind(&socket).unwrap();
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let fake = {
        let (asked, answer) = (asked.clone(), io.answer.clone());
        std::thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            let (mut buffer, mut chunk) = (Vec::new(), [0; 4096]);
            let request = loop {
                let n = connection.read(&mut chunk).unwrap();
                assert!(n > 0);
                buffer.extend_from_slice(&chunk[..n]);
                if let Some(request) = Peer::envelopes(&mut buffer).unwrap().into_iter().next() { break request }
            };
            asked.lock().unwrap().push(request);
            let mut bytes = Vec::new();
            messages::wire::sized(&mut bytes, |out| answer.write(out));
            connection.write_all(&bytes).unwrap();
            // The replay ends the connection once its recorded frames are all asked and answered, as the helper did.
            assert_eq!(connection.read(&mut chunk).unwrap(), 0);
        })
    };
    let (mut app, helper) = UnixStream::pair().unwrap();
    app.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
    let served = {
        let (case, socket) = (case.clone(), socket.clone());
        std::thread::spawn(move || serve(&case, 0, Some((&socket, Path::new(FIXTURE_ROOT))), helper.try_clone().unwrap(), helper))
    };
    let send = |app: &mut UnixStream, envelope: &Envelope| { let mut bytes = Vec::new(); messages::wire::sized(&mut bytes, |out| envelope.write(out)); app.write_all(&bytes).unwrap() };
    let (mut buffer, mut got) = (Vec::new(), Vec::new());
    let mut until = |app: &mut UnixStream, count: usize, asked_then: &mut Vec<usize>| {
        let mut chunk = [0; 4096];
        for _ in 0.. {
            if got.len() >= count { break }
            let n = app.read(&mut chunk).unwrap();
            assert!(n > 0, "the replay ended early");
            buffer.extend_from_slice(&chunk[..n]);
            for envelope in Peer::envelopes(&mut buffer).unwrap() { asked_then.push(asked.lock().unwrap().len()); got.push(back(envelope, &io.calls)) }
        }
    };
    let mut asked_then = Vec::new();
    send(&mut app, &again(&io.open));
    until(&mut app, 2, &mut asked_then);
    send(&mut app, &again(&io.close));
    until(&mut app, 3, &mut asked_then);
    app.shutdown(std::net::Shutdown::Write).unwrap();
    served.join().unwrap().unwrap();
    fake.join().unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
    assert_eq!(got, vec![io.opened, io.state, io.closed]);
    assert_eq!(asked_then[1..], [1, 1], "the state came after the fixture was asked");
    assert_eq!(*asked.lock().unwrap(), vec![io.request]);
}


/// Concurrent reads of different roots (SpaceBranchReader: 4 at once, the next waiting space when one ends) open in
/// the order their tasks run, which a replay does not reproduce: a root the recording opened in a later batch can open
/// first. Its open is the recorded one of that root and its state comes once it is open, not after the recording's
/// earlier batch closed. SpaceBranchTests testConcurrentSpacesAllReceiveBranches:100: 8 of 12 reads waited for states
/// held behind opens the app never sent then and ended nil at their 3 s deadline.
#[test]
fn a_root_opened_in_another_batch_gets_its_own_state_at_once() {
    let call = |n: u64, command: Command| { let (part, id) = command.id(); Envelope::Call(EnvelopeCall { route: 0, call: n, part, command: id, params: command.encoded() }) };
    let ok = |n: u64| Envelope::Result(EnvelopeResult { route: 0, call: n, outcome: Outcome::Ok(Vec::new()) });
    let open = |n: u64, object: u32, root: &str| call(n, Command::Git(command::Git::Open(messages::api::GitOpenParams { object,
        key: messages::api::GitKey { root: root.as_bytes().to_vec(), item: messages::api::GitItem::Branch } })));
    let close = |n: u64, object: u32| call(n, Command::Git(command::Git::Close(messages::api::GitCloseParams { object })));
    let state = |object: u32, branch: &str| {
        let update = Notify::Git(messages::api::notify::Git::State(messages::api::GitUpdate { object, version: 1,
            state: Some(messages::api::GitState::Branch(messages::api::GitStateBranch { branch: Some(branch.into()) })), error: None }));
        let (part, notify) = update.id();
        Envelope::Notify(EnvelopeNotify { route: 0, part, notify, data: update.encoded() })
    };
    // Recorded: roots a and b, then c and d (two at once).
    let mut peer = captured(vec![
        (true, Some(open(1, 1, "/a"))), (true, Some(open(2, 2, "/b"))), (false, Some(ok(1))), (false, Some(ok(2))),
        (false, Some(state(1, "ta"))), (false, Some(state(2, "tb"))),
        (true, Some(close(3, 1))), (true, Some(close(4, 2))), (false, Some(ok(3))), (false, Some(ok(4))),
        (true, Some(open(5, 3, "/c"))), (true, Some(open(6, 4, "/d"))), (false, Some(ok(5))), (false, Some(ok(6))),
        (false, Some(state(3, "tc"))), (false, Some(state(4, "td"))),
        (true, Some(close(7, 3))), (true, Some(close(8, 4))), (false, Some(ok(7))), (false, Some(ok(8))),
        (false, None),
    ]);
    let branch = |out: &[Envelope]| -> Vec<(u32, String)> { out.iter().filter_map(|e| match e { Envelope::Notify(n) => match Notify::read(n.part, n.notify, &n.data) {
        Some(Notify::Git(messages::api::notify::Git::State(messages::api::GitUpdate { object, state: Some(messages::api::GitState::Branch(b)), .. }))) => Some((object, b.branch.unwrap_or_default())), _ => None }, _ => None }).collect() };
    let live = |object: u32| object + SHIFT;
    let mut got = branch(&peer.start().unwrap());
    // This run's tasks: a and c first, in its own objects 1 and 2; each read that ends hands its slot on (b, then d).
    got.extend(branch(&peer.send(again(&open(1, 1, "/a"))).unwrap()));
    got.extend(branch(&peer.send(again(&open(2, 2, "/c"))).unwrap()));
    assert_eq!(got, vec![(live(1), "ta".into()), (live(2), "tc".into())], "both reads under way get their own root's state");
    let mut got = Vec::new();
    for (n, step) in [close(3, 1), open(4, 3, "/b"), close(5, 2), open(6, 4, "/d"), close(7, 3), close(8, 4)].into_iter().enumerate() {
        got.extend(branch(&peer.send(again(&step)).unwrap_or_else(|e| panic!("step {n}: {e}"))));
    }
    assert_eq!(got, vec![(live(3), "tb".into()), (live(4), "td".into())]);
}

#[test]
fn closing_a_route_or_link_cannot_skip_recorded_input() {
    let command = Command::Pty(command::Pty::Send(messages::api::PtySendParams { object: 7, bytes: b"x".to_vec() }));
    let (part, id) = command.id();
    let input = Envelope::Call(EnvelopeCall { route: 2, call: 1, part, command: id, params: command.encoded() });
    let close = Command::Ssh(command::Ssh::Close(messages::api::SshRoute { route: 2, ..Default::default() }));
    let (part, id) = close.id();
    let close = Envelope::Call(EnvelopeCall { route: 0, call: 2, part, command: id, params: close.encoded() });
    for route in [true, false] {
        let mut frames = vec![(true, Some(input.clone())), (false, Some(Envelope::Result(EnvelopeResult {
            route: 2, call: 1, outcome: Outcome::Ok(Vec::new()),
        })))];
        if route { frames.push((true, Some(close.clone()))) }
        frames.push((false, None));
        let mut peer = captured(frames);
        peer.start().unwrap();
        let err = if route { peer.send(again(&close)).unwrap_err() } else { peer.finish().unwrap_err() };
        assert!(err.to_string().contains("pty.send"), "{err}");
    }
}
