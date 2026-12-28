//! A recorded case served to its live app, the app's replay (spec "Replays"): each helper process of the case left its
//! app link (`link-<pid>-0.rpl.zst`: the helper's `link` frames, what it read the app's, what it wrote its own), and the
//! app's n-th helper start is answered from the n-th of them; nothing runs. The app's frames match recorded ones by
//! `Expected::matches` (the one equality, with its masks) once renumbered as recorded: the app numbers its calls and
//! objects anew each run. The app's frames before the next helper frame may come in any order; a keyed run (a last one
//! wins command: its recorded calls with one key in a segment) takes any number of the app's calls with that key, until
//! a newer segment has its own, and ends on its recorded last value; the close comes last, in recorded order. A frame
//! the segment does not have but the link has later (the app's own concurrency sent it before helper frames it followed
//! in the recording: a key typed while an integration's setup was still to go, a pane's occlusion once its id is known)
//! is answered at once with that frame's recorded answer, and skipped when the recording gets there. A recorded state
//! report (a keyed command marked `report`: spec "Small things", show, resize, focus are state, the last one wins; the
//! app reports them when its UI does) never holds the helper's frames after it, but a focus: what the helper sent after
//! a focus may be its effect (the pane it selected), so it holds them until the app sent it or something recorded after
//! it, a waiting check advanced, or the app sent nothing for a while. Sent, a report joins its key's run; never sent, it
//! is passed by. Any other keyed command (a detach, a move, a rename) is a change the helper's frames after it
//! follow: it holds them as a strict call does, its run coalescing and settling as any run (last one wins is about
//! superseding, not about coming before its effects). Calls
//! alike but for their objects can come in another order: their objects were paired as they came, and a later call
//! that pairs them the other way swaps them back while nothing sent or taken tells the two apart. The app's journal rows
//! (its system.* calls) are frames of the link like any: the app sends its own (an open, an output) as it acts; a row its
//! world gave it (an answer, a failure, an input) is the peer's to give (system.row, its ticket the app's), the app's
//! echo of it being the recorded frame. A lifetime opened on this link (not a step, not an observation) is a stream of
//! its own (spec "Mosh"): its rows come in its order, the next once the app echoed the one before and sent what
//! the lifetime has before it, and neither holds nor is held by the link's other frames; any other row comes at its
//! recorded place, the helper's frames after it waiting for its echo. Observations
//! (asked as often as the app polls: open.observe., open.identity., or a test's check, `poll`) never hold anything back:
//! an ask gets the answer to the newest recorded ask of its kind and input before where the replay is, on whichever of
//! the case's links the recording kept it (the world may answer after the helper changed). The journal spans the case's
//! helper starts: a lifetime the app carries to a later one (system.carry) is the one the recording had open where that
//! link starts, of its kind and input, the oldest first; a row waits until its ticket is the app's. Work the recording
//! never saw begin gets an `unrecorded` row, unless it differs from a recorded open of its kind still to come. A step's check
//! window (its wake's mark..end: inputs read while the check ran) is held until the step's open; system.advance frees it
//! as a failing check needs. system.rows gives what the app needs before any I/O: the seed and the ids made. The
//! helper's fixture I/O (a test's Git observations it asked the app's fixture for, recorded beside the link in its order)
//! is asked of the app's fixture again where the helper asked it, and the fixture's answers, checked against the
//! recorded ones, hold the helper's frames recorded after them.
use captures::{Entry, Event, Expected, Reader};
use messages::api::{Call, Command, Envelope, EnvelopeCall, EnvelopeNotify, EnvelopeResult, Notify, Outcome, SystemCall, SystemCallParams, SystemEventParams, SystemOpenParams, SystemRow, SystemRows, SystemValues, command, commands};
use std::{collections::{BTreeMap, BTreeSet}, fs::File, io, path::{Path, PathBuf}};

#[cfg(test)]
#[path = "peer.test.rs"]
mod tests;

/// A recorded frame of the link, in order: the app's (`read`) or the helper's; `envelope` none: the recorded close.
/// `folded`: the helper frames `paired` took out right before this one (an act's outcome answer, which the app counted as
/// received when it recorded).
struct Frame { expected: Expected, read: bool, envelope: Option<Envelope>, done: bool, folded: u64, adopted: bool }

/// A frame of the helper's fixture I/O (a test's physical observations it asks the app's fixture for: the helper's
/// `--fixture-io`, the app's GitFixture.swift), recorded on its link capture, one `fixture/<n>` stream per connection
/// (named by the fixture's root): its request (written) or the app's answer (`read`), and the link frame recorded right
/// after it (`at`; the link's length when none).
struct Fixture { expected: Expected, read: bool, root: Vec<u8>, at: usize, done: bool }

/// A call's key: route, part, command and its key fields' bytes.
type Key = (u64, u16, u16, Vec<u8>);

/// What a renamed call paired: objects and journal tickets, each (recorded, now).
type Pairs = (Vec<(u32, u32)>, Vec<(u64, u64)>);

/// A keyed run: its recorded last call (the value it must end on), the app's last call and the outcome each of the
/// app's calls gets (the recorded last call's).
struct Run { last: usize, number: u64, sent: EnvelopeCall, outcome: Option<Outcome> }

pub struct Peer {
    origins: BTreeMap<(u64,u64),CallerOwner>,
    owners: BTreeMap<(u64,u64),CallerOwner>,
    /// Acknowledgement order (a stdio case's application edges, by their receipts): each recorded application end
    /// and the helper frame its receipt names; the app's notes in flight (their answers it does not count); what the
    /// app has received on this link; how far `sent` is written; where each given frame landed in what it received.
    ends: Vec<(usize, Option<usize>)>,
    noting: BTreeSet<(u64, u64)>,
    received: u64,
    wired: usize,
    landed: BTreeMap<usize, u64>,
    /// The app's replay notes (replay.* system.calls, which name no place in a stream): how many of each kind came.
    noted: BTreeMap<String, usize>,
    frames: Vec<Frame>,
    rows: Vec<(SystemRow, u64)>,
    /// The app's calls: recorded (route, number) -> its number now.
    calls: BTreeMap<(u64, u64), u64>,
    /// A keyed run's calls (open or settled), recorded and the app's: a cancel of any of one is a cancel of any other.
    members: Vec<(u64, BTreeSet<u64>, BTreeSet<u64>)>,
    /// Objects: recorded -> now, and now -> recorded.
    objects: BTreeMap<u32, u32>,
    aliases: BTreeMap<u32, u32>,
    runs: BTreeMap<Key, Run>,
    /// Admitted state subscriptions whose captured initial state and ACK still wait together.
    openings: BTreeSet<usize>,
    /// The app's calls taken (recorded frame, the app's call) and the helper's frames sent (recorded frame, as sent):
    /// what a swap of object pairs must leave as it was.
    taken: Vec<(usize, EnvelopeCall)>,
    sent: Vec<(usize, Envelope)>,
    ended: bool,
    observed: bool,
    /// Forwarded-call results actually returned, including keyed replies absent from `sent`.
    completed: BTreeSet<(u64, u64)>,
    /// The recorded state reports, by route and number.
    states: BTreeSet<(u64, u64)>,
    /// The routes the helper ended in this link's recording (ssh.ended).
    ended_routes: BTreeSet<u64>,
    /// Journal rows given (system.row), awaiting or past their echo.
    given: BTreeSet<usize>,
    /// Journal tickets: recorded -> now, and now -> recorded.
    tickets: BTreeMap<u64, u64>,
    ticket_aliases: BTreeMap<u64, u64>,
    /// Recorded frames the app makes as often as it does, never holding anything back: observations (their opens, rows
    /// and results) and a renderer's drawing and typing (what the app sends its renderer child, with their results).
    observations: BTreeSet<usize>,
    /// Lifetimes whose renderer child connected (recorded tickets), what the app typed to each since its last hand-back;
    /// each step's open with its row, and every frame of the test's steps (theirs and the helper's results to them) with
    /// its step's open.
    renderers: BTreeSet<u64>,
    typed: BTreeMap<u64, Vec<u8>>,
    steps: Vec<(usize, Option<usize>)>,
    stepped: BTreeMap<usize, usize>,
    /// The app's observation tickets whose echo is still to come; the newest recorded ask (its row in the case's
    /// journal) each kind and input got, a test's (`poll`) apart from the app's.
    asked: BTreeSet<u64>,
    last: BTreeMap<(String, Vec<u8>, bool), usize>,
    /// The app's tickets of work the recording never saw begin: their frames are dropped.
    unseen: BTreeSet<u64>,
    /// Check windows: a step's open and the rows read while its check ran; the rows freed by system.advance; what the
    /// peer had given at the advance before (a second one with nothing given since frees).
    windows: Vec<(usize, Vec<usize>)>,
    freed: BTreeSet<usize>,
    armed: Option<usize>,
    /// Built once, so a link of many frames (a journal's 100k rows) is no quadratic walk: the helper's results by their
    /// call, the app's calls' commands and frames by their number, the app's frames by shape, its keyed calls by key, its
    /// opens by kind; where the first frame still to come is.
    results: BTreeMap<(u64, u64), usize>,
    /// Keyed results recorded after cancellation retain their captured completion boundary.
    cancelled: BTreeSet<(u64, u64)>,
    /// The app's requests it cancelled before it heard their answer (upstream's inert cancels, 2dc162c9
    /// AppReplay.swift:859-866: `!heard`): the cancel follows UI timing, a run sends it or not. The request still holds what the helper sent after it (it may have acted on it).
    inert: BTreeSet<(u64, u64)>,
    /// Inert cancels the app sent in the same turn as their call (same clock, no helper frame between), by the cancel's
    /// frame and its call's: upstream's synchronous journal never handed out the answer before such a cancel (2dc162c9
    /// AppReplay.swift:859-866 with its in-process pump), so the answer waits for it (spec "How protocol works?": the late answer is
    /// ignored). Released by the cancel, or once the app sent another frame after taking the call (it went on uncancelled).
    turns: BTreeMap<usize, usize>,
    /// The furthest recorded app frame taken: a state report recorded before it was passed by; the reports a waiting
    /// check let go (system.advance).
    beyond: usize,
    let_go: BTreeSet<usize>,
    /// Keyed changes (a detach, a move: no state report) whose recorded answer comes where it was recorded, to every call
    /// of the app's in their run: the answer may follow what the app did after the call (a stopped server's restore).
    deferred: BTreeSet<(u64, u64)>,
    /// Recorded objects opened by an open equal to another's but for the object (`anonymous`): the app's objects pair
    /// with them by what it does with them first, so only their calls try a swap before a frame further on.
    twins: BTreeSet<u32>,
    commands: BTreeMap<(u64, u64), (u16, u16)>,
    requests: BTreeMap<(u64, u64), usize>,
    shapes: BTreeMap<Shape, Vec<usize>>,
    keys: BTreeMap<Key, Vec<usize>>,
    kinds: BTreeMap<String, Vec<usize>>,
    front: std::cell::Cell<usize>,
    /// The case's journal (`rows`): each frame's place in it (its rows before the frame), its observation asks by kind
    /// and input with the row answering each, and the lifetimes it had open where this link starts (the oldest first)
    /// no carry took yet.
    before: Vec<usize>,
    asks: BTreeMap<(String, Vec<u8>), Vec<usize>>,
    replies: BTreeMap<usize, usize>,
    lives: Vec<SystemOpenParams>,
    /// Lifetimes opened on this link (not a step, not an observation), each its own stream (spec "Mosh": order only
    /// within a stream): its recorded frames in order (its open, the app's outputs, the rows its world gave), and the
    /// lifetime each such frame (and the helper's result to it) belongs to. None holds the link's other frames, nor do
    /// they hold it: its rows come in their order, the next once the app echoed the one before.
    streamed: BTreeMap<u64, Vec<usize>>,
    /// Per lifetime, where in `streamed` its first frame not done yet is (every one before it is done).
    unfinished: BTreeMap<u64, usize>,
    /// The frames of none of the link's lifetimes, in order: the rest are always aside, so the scans for the replay's next
    /// frame step over a lifetime's (a flood's thousands of rows) at once.
    mains: Vec<usize>,
    /// Past every frame before it that is not an act of the app's still to do (`unacted`; acts are only ever done).
    acted: usize,
    stream_of: BTreeMap<usize, u64>,
    /// The app's own I/O (system.call), one stream per kind and input: the recorded calls in order, and how many of each
    /// the app had (past the last: the last again, as an asked-again read); the recorded `value.` calls in order.
    /// The app's own I/O over the whole case (its helper starts in order), per kind and input: a replayed call that says
    /// which of its stream it is (`at`) gets that one's answer, whichever start the recording sent it on.
    streams: Streams,
    /// Per observation stream, how far its answers moved from the app's count to where the replay is (`anchored`).
    drift: BTreeMap<(String, Vec<u8>), isize>,
    /// The app's steps not answered yet (held until it did what the recording did before them).
    held: Vec<Envelope>,
    values: Vec<SystemCallParams>,
    /// The app's requests answered though the recording lacks them (`unrecorded`), by route and number.
    extra: BTreeSet<(u64, u64)>,
    /// The helper's fixture I/O, in recorded order: a request goes once the link is where the helper wrote it, an answer
    /// holds the helper's link frames recorded after it until the app gave it (`fence`).
    fixture: Vec<Fixture>,
    /// The app's calls a keyed run took (route, number): their run answers the last one only, so one can still be in
    /// flight when the app cancels it (at teardown, the calls not answered yet).
    keyed: BTreeSet<(u64, u64)>,
}

/// A recorded system.call frame's params.
fn io(call: &EnvelopeCall) -> Option<SystemCallParams> {
    (system(call) && call.command == commands::SystemCall::ID).then(|| SystemCallParams::decode(&call.params)).flatten()
}

/// What can take an app frame: its kind, route and (a call's) part and command; another shape never matches it.
type Shape = (u8, u64, u16, u16);
type CallerOwner = (String, Option<applications::Source>);

fn shape(envelope: &Envelope) -> Shape {
    match envelope {
        Envelope::Call(c) => (0, c.route, c.part, c.command),
        Envelope::Cancel(c) => (1, c.route, 0, 0),
        Envelope::Result(r) => (2, r.route, 0, 0),
        Envelope::Notify(n) => (3, n.route, n.part, n.notify),
        _ => (4, 0, 0, 0),
    }
}

/// A journal row the app's world gave it (an answer, a failure, an input): the peer's to give (system.row).
fn row(call: &EnvelopeCall) -> bool {
    system(call) && [commands::SystemAnswer::ID, commands::SystemFailure::ID, commands::SystemInput::ID].contains(&call.command)
}

/// What a journal row the app's world gave it (an answer, a failure, an input) tells the app (system.row's params), its
/// ticket as recorded.
fn event(row: &SystemRow) -> Option<SystemEventParams> {
    match row {
        SystemRow::Answer(p) => Some(SystemEventParams { ticket: p.ticket, kind: "in.result".into(), value: p.value.clone() }),
        SystemRow::Failure(p) => Some(SystemEventParams { ticket: p.ticket, kind: "in.error".into(), value: p.failure.clone() }),
        SystemRow::Input(p) => Some(p.clone()),
        _ => None,
    }
}

/// Journal row `params` given to the app (system.row).
fn note(params: SystemEventParams) -> Envelope {
    let notify = Notify::System(messages::api::notify::System::Row(params));
    let (part, id) = notify.id();
    Envelope::Notify(EnvelopeNotify { route: 0, part, notify: id, data: notify.encoded() })
}

/// The system.row telling the app the recording never saw its ticket's work begin (or never answered that observation):
/// no row comes for it.
fn unrecorded(ticket: u64) -> Envelope { note(SystemEventParams { ticket, kind: "unrecorded".into(), value: Vec::new() }) }

/// The journal ticket a row names (seed, made and finish name none).
fn ticketed(row: &SystemRow) -> Option<u64> {
    match row {
        SystemRow::Open(p) => Some(p.ticket),
        SystemRow::Answer(p) => Some(p.ticket),
        SystemRow::Failure(p) => Some(p.ticket),
        SystemRow::Input(p) | SystemRow::Output(p) => Some(p.ticket),
        _ => None,
    }
}

fn open(call: &EnvelopeCall) -> Option<SystemOpenParams> {
    match Command::read(call.part, call.command, &call.params)? { Command::System(command::System::Open(p)) => Some(p), _ => None }
}

/// An open the app asks as often as it polls: an observation, an identity, a test's check.
fn observes(p: &SystemOpenParams) -> bool { p.poll || p.kind.starts_with("open.observe.") || p.kind.starts_with("open.identity.") }

/// The journal ticket a call names.
fn ticket(call: &EnvelopeCall) -> Option<u64> {
    let mut found = None;
    Command::tickets_mut(call.part, call.command, &call.params, &mut |t| { found = Some(t); t })?;
    found
}

/// A recorded row ends its ticket's lifetime: a result, an error, an exit or an end.
fn ends(row: &SystemRow) -> bool {
    match row {
        SystemRow::Answer(_) | SystemRow::Failure(_) => true,
        SystemRow::Input(p) => p.kind == "in.exit" || p.kind == "in.end",
        _ => false,
    }
}

/// An integer field of a journal value (the app's own value encoding: an object's entry is its key, a u32 LE length then
/// its bytes, then its value, an integer being 3 and an i64 LE): a step's wake names its check window by `mark` and `end`.
fn wake(value: &[u8], name: &str) -> Option<usize> {
    let key: Vec<u8> = (name.len() as u32).to_le_bytes().into_iter().chain(name.bytes()).collect();
    let at = value.windows(key.len()).position(|w| w == key.as_slice())? + key.len();
    let number: [u8; 8] = value.get(at + 1..at + 9)?.try_into().ok()?;
    (*value.get(at)? == 3).then(|| usize::try_from(i64::from_le_bytes(number)).ok()).flatten()
}

fn invalid(why: String) -> io::Error { io::Error::new(io::ErrorKind::InvalidData, why) }

/// The bytes a journal value holds (the app's value encoding: 11, a u32 LE length, the bytes); none for another value.
fn raw(value: &[u8]) -> &[u8] {
    match value {
        [11, a, b, c, d, rest @ ..] => &rest[..rest.len().min(u32::from_le_bytes([*a, *b, *c, *d]) as usize)],
        _ => &[],
    }
}

/// Bytes without focus reports (DECSET 1004: ESC [ I, ESC [ O): they follow window activation, which the run decides.
fn unfocused(bytes: &[u8]) -> Vec<u8> {
    let (mut out, mut at) = (Vec::with_capacity(bytes.len()), 0);
    for _ in 0.. {
        if at >= bytes.len() { break }
        if bytes[at..].starts_with(b"\x1b[I") || bytes[at..].starts_with(b"\x1b[O") { at += 3 } else { out.push(bytes[at]); at += 1 }
    }
    out
}

/// `envelope` as the link would have recorded it.
fn frame(read: bool, envelope: &Envelope) -> Entry {
    let mut bytes = Vec::new();
    messages::wire::sized(&mut bytes, |out| envelope.write(out));
    Entry { stream: "link".into(), clock: 0, event: if read { Event::Read(bytes, None) } else { Event::Write(bytes, None) }, error: None }
}

fn system(call: &EnvelopeCall) -> bool { call.route == 0 && call.part == commands::SystemOpen::PART }

/// A state report that changes what the helper reports back: a focus selects the multiplexer's pane and window (the tree
/// after it names them active). The other reports (a view shown, its size, its scroll, its colors) are the UI's own
/// state the helper follows; what it sends after them is not their effect.
fn selects(call: &EnvelopeCall) -> bool { (call.part, call.command) == (commands::MuxFocus::PART, commands::MuxFocus::ID) }

/// A system call that is a journal row (the older journal's): not the app's I/O, its close or a test's step.
fn row_kind(call: &EnvelopeCall) -> bool {
    system(call) && ![commands::SystemCall::ID, commands::SystemClose::ID, commands::SystemStep::ID].contains(&call.command)
}

fn key(call: &EnvelopeCall) -> Option<Key> {
    Command::key(call.part, call.command, &call.params).map(|bytes| (call.route, call.part, call.command, bytes))
}

/// A link capture's frames and the journal rows among the app's.
fn read(path: &Path) -> io::Result<(Vec<Frame>, Vec<(SystemRow, u64)>)> {
    read_with(path, false)
}

/// New application facts require a real closed link; the established reader keeps its historical cut handling.
fn read_with(path:&Path,complete:bool)->io::Result<(Vec<Frame>,Vec<(SystemRow,u64)>)>{read_stream(path,complete,"link")}

struct Input { path:PathBuf,stream:String,epoch:Option<u64>,recorder:bool }
impl Input {
    fn read(&self,complete:bool)->io::Result<(Vec<Frame>,Vec<(SystemRow,u64)>)>{read_stream(&self.path,complete||self.recorder||self.epoch.is_some(),&self.stream)}
    fn streams(&self,complete:bool)->io::Result<(Vec<Frame>,Vec<(SystemRow,u64)>,Vec<Fixture>)>{read_streams(&self.path,complete||self.recorder||self.epoch.is_some(),&self.stream)}
}

// APP source discovery is independent of a business producer creating or finishing its RAW file.
// Role2 input frames are app send attempts. Written/error facts validate actual transport outcomes separately;
// only observed output and terminal EOF determine what the app receives. RAW still uses each producer's own tape.
fn inputs(folder:&Path)->io::Result<Vec<Input>> {
    let mut role=None;
    for file in std::fs::read_dir(folder)? {
        let file=file?;let name=file.file_name();let name=name.to_string_lossy();
        if !name.starts_with("link-")||!name.ends_with("-0.rpl.zst"){continue}
        // A dead producer is not an authority for APP completeness; only the explicitly complete control role is.
        let Ok((frames,_))=read_stream(&file.path(),false,"link") else{continue};
        for frame in frames.iter().filter(|f|f.read){
            let Some(Envelope::Call(call))=&frame.envelope else{continue};
            let Some(params)=io(call).filter(|p|p.kind=="value.recorder") else{continue};
            let value=params.result.as_ref().ok_or_else(||invalid("recorder contract has no result".into()))?;
            let view=messages::value::view(value);
            if view.get("version").and_then(|v|v.unsigned())!=Some(2){return Err(invalid("unknown recorder contract".into()))}
            let name=view.get("observer").and_then(|v|v.string()).ok_or_else(||invalid("recorder contract has no observer".into()))?;
            if Path::new(name).components().count()!=1||!matches!(Path::new(name).components().next(),Some(std::path::Component::Normal(_))){return Err(invalid("invalid recorder observer path".into()))}
            read_stream(&file.path(),true,"link")?;
            if role.replace((file.path(),folder.join(name))).is_some(){return Err(invalid("duplicate recorder contract".into()))}
        }
    }
    let Some((control,observer))=role else{return Ok(links(folder)?.into_iter().map(|path|Input{path,stream:"link".into(),epoch:None,recorder:false}).collect())};
    let mut reader=Reader::new(File::open(&observer)?,captures::LIMIT)?;
    let mut owners=BTreeMap::new();let mut closed=BTreeSet::new();let mut writing=BTreeMap::<u64,u64>::new();
    for _ in 0.. {
        let Some(expected)=reader.expected()? else{break};
        if expected.entry.stream.starts_with("source/")&&matches!(expected.entry.event,Event::Close){
            let source=expected.entry.stream.strip_prefix("source/").unwrap().parse::<u64>().map_err(|_|invalid("invalid observed source".into()))?;
            if writing.get(&source).copied().unwrap_or(0)!=0{return Err(invalid("observed source has an incomplete write attempt".into()))}
            closed.insert(expected.entry.stream);continue
        }
        if expected.entry.stream!="owners"{continue}
        if let Event::Record(op,args,_) = expected.entry.event {
            let value=messages::value::read(&args)?;let view=messages::value::view(&value);
            let source=view.get("source").and_then(|v|v.unsigned()).ok_or_else(||invalid("observed fact has no source".into()))?;
            let epoch=view.get("epoch").and_then(|v|v.unsigned()).ok_or_else(||invalid("observed fact has no epoch".into()))?;
            if op=="process"||op=="linked" {
                if source==0||owners.insert(source,epoch).is_some(){return Err(invalid("duplicate observed source open".into()))}
            } else if owners.get(&source)!=Some(&epoch){return Err(invalid("unbound observed owner fact".into()))}
            if op=="write.error"{
                let pending=writing.entry(source).or_default();
                if *pending==0{return Err(invalid("observed write error without an attempt".into()))}*pending=0;
            }
            if op=="attempt"||op=="written"{
                let count=view.get("value").and_then(|v|if op=="attempt"{v.unsigned()}else{v.signed().and_then(|n|u64::try_from(n).ok())}).ok_or_else(||invalid("observed write has no byte count".into()))?;
                let pending=writing.entry(source).or_default();
                if count==0||(op=="attempt"&&*pending!=0)||(op=="written"&&count>*pending){return Err(invalid("invalid observed write completion".into()))}
                if op=="attempt"{*pending=count}else{*pending-=count}
            }
        }
    }
    let mut result=vec![Input{path:control,stream:"link".into(),epoch:None,recorder:true}];
    for (source,epoch) in owners{
        let stream=format!("source/{source}");
        if source!=result.len() as u64||!closed.remove(&stream){return Err(invalid("missing observed source or terminal close".into()))}
        result.push(Input{path:observer.clone(),stream,epoch:Some(epoch),recorder:false});
    }
    if !closed.is_empty(){return Err(invalid("observed close without owned source".into()))}Ok(result)
}

/// The link's heartbeat (ssh.received: how much one end took, spec "helper interfaces"): link control, timed by how the
/// reads were cut, never part of the exchange a replay matches or waits for.
fn heartbeat(envelope: &Envelope) -> bool {
    matches!(envelope, Envelope::Notify(n) if (n.route, n.part, n.notify) == (0, commands::SshOpen::PART, 1))
}

fn read_stream(path: &Path, complete: bool, stream:&str) -> io::Result<(Vec<Frame>, Vec<(SystemRow, u64)>)> {
    read_streams(path, complete, stream).map(|(frames, rows, _)| (frames, rows))
}

/// `read_stream`, with the helper's fixture I/O beside a `link` (its `fixture/<n>` streams).
fn read_streams(path: &Path, complete: bool, stream:&str) -> io::Result<(Vec<Frame>, Vec<(SystemRow, u64)>, Vec<Fixture>)> {
    streams_of(Reader::new(File::open(path)?, captures::LIMIT)?, complete, stream)
}

fn streams_of(mut reader: Reader<impl std::io::Read>, complete: bool, stream:&str) -> io::Result<(Vec<Frame>, Vec<(SystemRow, u64)>, Vec<Fixture>)> {
    let (mut frames, mut rows): (Vec<Frame>, _) = (Vec::new(), Vec::new());
    let (mut fixture, mut roots) = (Vec::new(), BTreeMap::new());
    for _ in 0.. {
        let mut expected = match reader.expected() {
            Ok(Some(expected)) => expected,
            Ok(None) => break,
            // A helper killed while it ran (a test ending it) never finished its capture: its link ends at the cut, as
            // the app saw it end.
            Err(e) if !complete && e.get_ref().is_some_and(|e| e.is::<captures::Unfinished>()) => {
                if let Some(last) = frames.last() {
                    let mut end = last.expected.clone();
                    (end.record, end.entry.event) = (end.record + 1, Event::Close);
                    frames.push(Frame { expected: end, read: false, envelope: None, done: false, folded: 0, adopted: false });
                }
                break
            }
            Err(e) => return Err(e),
        };
        if expected.entry.stream != stream {
            if stream == "link" && expected.entry.stream.starts_with("fixture/") {
                match &expected.entry.event {
                    Event::Open(open) => { roots.insert(expected.entry.stream.clone(), open.name.clone()); }
                    Event::Read(..) | Event::Write(..) => {
                        let root = roots.get(&expected.entry.stream).cloned().unwrap_or_default();
                        fixture.push(Fixture { read: matches!(expected.entry.event, Event::Read(..)), expected, root, at: 0, done: false });
                    }
                    _ => {}
                }
            }
            continue
        }
        expected.entry.stream = "link".into();
        let (read, envelope) = match &expected.entry.event {
            Event::Read(bytes, _) | Event::Write(bytes, _) => {
                let mut c = messages::wire::Cursor::new(bytes);
                let body = c.varint().and_then(|size| c.take(usize::try_from(size).ok()?)).filter(|_| !c.more());
                let envelope = body.and_then(Envelope::decode).ok_or_else(|| invalid(format!("record {}: not one whole envelope", expected.record)))?;
                (matches!(expected.entry.event, Event::Read(..)), Some(envelope))
            }
            Event::Close => (false, None),
            _ => continue,
        };
        if envelope.as_ref().is_some_and(heartbeat) { continue }
        if let Some(Envelope::Call(call)) = &envelope && read && row_kind(call) {
                let row = match Command::read(call.part, call.command, &call.params) {
                    Some(Command::System(command::System::Open(p))) => Some(SystemRow::Open(p)),
                    Some(Command::System(command::System::Answer(p))) => Some(SystemRow::Answer(p)),
                    Some(Command::System(command::System::Failure(p))) => Some(SystemRow::Failure(p)),
                    Some(Command::System(command::System::Input(p))) => Some(SystemRow::Input(p)),
                    Some(Command::System(command::System::Output(p))) => Some(SystemRow::Output(p)),
                    Some(Command::System(command::System::Made(p))) => Some(SystemRow::Made(p)),
                    Some(Command::System(command::System::Seed(p))) => Some(SystemRow::Seed(p)),
                    Some(Command::System(command::System::Finish(_))) => Some(SystemRow::Finish),
                    _ => None,
                };
                rows.push((row.ok_or_else(|| invalid(format!("record {}: a journal row that does not read", expected.record)))?, expected.entry.clock));
        }
        frames.push(Frame { expected, read, envelope, done: false, folded: 0, adopted: false });
    }
    let frames = paired(frames);
    for f in &mut fixture { f.at = frames.partition_point(|frame| frame.expected.record < f.expected.record); }
    Ok((frames, rows, fixture))
}

/// A recorded System operation is two app frames under one `operation` number: its start, sent before the app did it,
/// and its outcome. Read as one call at the start's place holding the outcome, so what the operation caused (recorded
/// after its start) stays after it, as upstream's journal kept the open row before the read (AppReplay.swift:475).
/// The outcome frame and the helper's answer to it go; a start without an outcome (a cut link) stays unanswered.
fn paired(mut frames: Vec<Frame>) -> Vec<Frame> {
    let mut starts = BTreeMap::new();
    let mut gone = BTreeSet::new();
    for i in 0..frames.len() {
        let Some(Envelope::Call(call)) = frames[i].envelope.as_ref().filter(|_| frames[i].read) else { continue };
        let Some((operation, outcome)) = io(call).and_then(|p| p.operation.map(|op| (op, p))) else { continue };
        if outcome.result.is_none() && outcome.error.is_none() { starts.insert(operation, i); continue }
        let Some(start) = starts.remove(&operation) else { frames[i].adopted = true; continue };
        let number = call.call;
        if let Some(Envelope::Call(call)) = &mut frames[start].envelope && let Some(params) = io(call) {
            call.params = SystemCallParams { result: outcome.result, error: outcome.error, ..params }.encoded();
        }
        gone.insert(i);
        gone.extend(frames.iter().position(|f| !f.read && matches!(&f.envelope, Some(Envelope::Result(r)) if r.route == 0 && r.call == number)));
    }
    let mut folded = 0;
    frames.into_iter().enumerate().filter_map(|(i, mut frame)| {
        if gone.contains(&i) { folded += u64::from(!frame.read); return None }
        frame.folded = std::mem::take(&mut folded);
        Some(frame)
    }).collect()
}

/// The case's app links in the order the app started their helpers: by when each helper's System capture began (its
/// name `helper-<pid>-<ns>`), else (older captures) by the first journal row each holds, one with neither last.
pub fn links(case: &Path) -> io::Result<Vec<PathBuf>> {
    let names: Vec<String> = std::fs::read_dir(case)?.filter_map(|e| e.ok()?.file_name().into_string().ok()).collect();
    let mut links = Vec::new();
    for name in &names {
        let Some(pid) = name.strip_prefix("link-").and_then(|n| n.strip_suffix("-0.rpl.zst")) else { continue };
        let path = case.join(name);
        let (frames, rows) = read(&path)?;
        // The app's own count of its starts (AppReplay.started: `value.start`, the link's first frame) orders them;
        // a recording without it, by when the helper began and its journal's first ticket.
        let start = frames.iter().filter(|f| f.read).find_map(|f| match &f.envelope { Some(Envelope::Call(c)) => io(c), _ => None })
            .filter(|p| p.kind == "value.start").and_then(|p| p.result).and_then(|v| unsigned(&v)).unwrap_or(u64::MAX);
        let began = names.iter().find_map(|n| n.strip_prefix(&format!("helper-{pid}-"))?.strip_suffix(".rpl.zst")?.parse::<u64>().ok());
        let first = rows.iter().find_map(|(row, _)| match row { SystemRow::Seed(_) => Some(0), row => ticketed(row) });
        links.push((start, began.is_none(), began.or(first).unwrap_or(u64::MAX), path));
    }
    links.sort();
    Ok(links.into_iter().map(|(_, _, _, path)| path).collect())
}

/// The app's own I/O per kind and input, in order over the case: each call with its frame when it is on this link.
type Streams = BTreeMap<(String, Vec<u8>), Vec<(SystemCallParams, Option<usize>)>>;

/// A link's I/O calls appended to their streams; `own`: the link served (its frames are marked done as answered).
fn add(streams: &mut Streams, frames: &[Frame], own: bool) {
    for (i, p) in frames.iter().enumerate().filter(|(_, f)| f.read).filter_map(|(i, f)| match &f.envelope { Some(Envelope::Call(c)) => io(c).map(|p| (i, p)), _ => None }) {
        streams.entry(stream(&p)).or_default().push((p, own.then_some(i)));
    }
}

/// An operation's outcome recorded on a later helper start than its start (the operation ended the helper that took
/// its start: a test killing it, the app sending the outcome on the next one): folded into its start's call, as
/// `paired` folds one within a link, so the replay's ask at the start's place gets it.
fn adopt(streams: &mut Streams) {
    for calls in streams.values_mut() { adopted_into(calls, |call| &mut call.0) }
}

/// `calls` (the case's I/O in order) with each later outcome folded into its operation's start.
/// An outcome of an operation already answered (the app sent it again on its next helper: the one that had written it
/// ended before its ack, AppReplay `Outbox.deliver`) goes too: it is no answer of its own.
fn adopted_into<T>(calls: &mut Vec<T>, params: impl Fn(&mut T) -> &mut SystemCallParams) {
    let mut starts = BTreeMap::new();
    let mut gone = BTreeSet::new();
    let mut answered = BTreeSet::new();
    for i in 0..calls.len() {
        let p = params(&mut calls[i]).clone();
        let Some(operation) = p.operation else { continue };
        if p.result.is_none() && p.error.is_none() { starts.insert(operation, i); continue }
        let Some(start) = starts.remove(&operation) else {
            if !answered.insert(operation) { gone.insert(i); }
            continue
        };
        answered.insert(operation);
        let at = params(&mut calls[start]);
        *at = SystemCallParams { result: p.result, error: p.error, ..at.clone() };
        gone.insert(i);
    }
    let mut i = 0;
    calls.retain(|_| { i += 1; !gone.contains(&(i - 1)) });
}

/// A number in the app's value encoding (JSON text).
fn unsigned(value: &messages::api::SystemValue) -> Option<u64> {
    match value.nodes.as_slice() { [n] if n.kind == messages::api::SystemKind::UNSIGNED => n.number, _ => None }
}

/// The isolated fixture server has no query hooks. Only its single read command with literal field formats is a
/// poll; actions, command chains and formats that can run or evaluate code remain required.
fn observes_io(p: &SystemCallParams) -> bool {
    if p.kind.starts_with("observe.") { return true }
    if p.kind != "fixture.tmux.command" { return false }
    let Some(value) = p.value.as_ref().and_then(|value| messages::value::read(&value.encoded()).ok()) else { return false };
    let value = messages::value::view(&value);
    let Some(executable) = value.get("executable").and_then(|v| v.string()) else { return false };
    if Path::new(executable).file_name().and_then(|s| s.to_str()) != Some("tmux") { return false }
    let Some(args) = value.get("arguments").and_then(|v| v.array()).and_then(|v| v.map(|v| v.string()).collect::<Option<Vec<_>>>()) else { return false };
    let ["-u", "-L", socket, rest @ ..] = args.as_slice() else { return false };
    if socket.is_empty() || args.iter().any(|arg| arg.contains(';')) { return false }
    let format = match rest {
        ["display-message", "-p", "-t", target, format] if !target.is_empty() && !target.starts_with('-') => format,
        ["display-message", "-p", format] | ["list-panes", "-a", "-F", format] | ["list-panes", "-F", format] => format,
        _ => return false,
    };
    !format.starts_with('-') && format.split('#').skip(1).all(|part| part.strip_prefix('{').and_then(|part| part.split_once('}')).is_some_and(|(name, _)| !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')))
}

/// A System call the app makes as often as it does, holding nothing back: an observation (asked any number of times, the
/// answer what the recording saw), a value it made, the recorder's own metadata. An action (a write, a signal, a fixture's
/// command) is in order, as upstream's journal consumed acts (AppReplay.swift:469-482, observations :426-438): what the
/// helper recorded after it comes after it.
/// An application's end is not one: what the helper sent after it waits for the replay's own end (the app had applied
/// that notify before the answers recorded after it; workdir design: order by acknowledgement).
/// What the app had received of its link when it applied (an application token's source receipt).
fn receipt(p: &SystemCallParams) -> Option<u64> {
    let value = messages::value::read(&p.value.as_ref()?.encoded()).ok()?;
    messages::value::view(&value).get("source")?.get("received")?.unsigned()
}

fn observation(p: &SystemCallParams) -> bool { observes_io(p) || p.kind.starts_with("value.") || p.kind.starts_with("replay.") && p.kind != "replay.application.end" }

/// A system.call's stream: its kind and its input as the app encoded it.
/// A replay note's value names this run's receipts and owners, never the recording's: its kind alone is its stream.
fn stream(p: &SystemCallParams) -> (String, Vec<u8>) {
    if p.kind.starts_with("replay.") { return (p.kind.clone(), Vec::new()) }
    ((if observes_io(p) && p.kind == "fixture.tmux.command" { "observe.fixture.tmux.command" } else { &p.kind }).into(), p.value.as_ref().map(|v| v.encoded()).unwrap_or_default())
}

/// Opens whose sole effect is registering an object state stream (SSH open starts a process).
fn subscription(call: &EnvelopeCall) -> Option<u32> {
    match Command::read(call.part, call.command, &call.params)? {
        Command::Mux(command::Mux::Open(p)) => Some(p.object),
        Command::Chat(command::Chat::Open(p)) => Some(p.object),
        Command::Files(command::Files::Open(p)) => Some(p.object),
        Command::Git(command::Git::Open(p)) => Some(p.object),
        Command::Pty(command::Pty::Open(p)) => Some(p.object),
        _ => None,
    }
}

/// An open whose object only reports what it read (a git read: a branch, a status): its states depend on nothing else
/// the app does, and nothing else the helper does depends on it. Concurrent reads open in the order their tasks run.
fn read_only(call: &EnvelopeCall) -> bool { matches!(Command::read(call.part, call.command, &call.params), Some(Command::Git(command::Git::Open(_)))) }

/// Keep this list explicit. New commands are required until classified here.
fn background(call: &EnvelopeCall) -> bool {
    subscription(call).is_some() || closes(call) || matches!(Command::read(call.part, call.command, &call.params),
        Some(Command::Chat(command::Chat::Launches(_)) | Command::Stats(command::Stats::Get(_)) | Command::Local(command::Local::Links(_))))
}

/// The route an ssh.close names.
fn ssh_close(call: &EnvelopeCall) -> Option<u64> {
    (call.part == commands::SshClose::PART && call.command == commands::SshClose::ID).then(|| messages::api::SshRoute::decode(&call.params)).flatten().map(|p| p.route)
}

fn closes(call: &EnvelopeCall) -> bool {
    matches!(Command::read(call.part, call.command, &call.params), Some(Command::Mux(command::Mux::Close(_)) | Command::Chat(command::Chat::Close(_))
        | Command::Pty(command::Pty::Close(_)) | Command::Git(command::Git::Close(_)) | Command::Files(command::Files::Close(_))))
}

/// An open with its object left out: equal for opens that nothing but the app's object number tells apart.
fn anonymous(call: &EnvelopeCall) -> Option<(u64, Vec<u8>)> {
    let command = match Command::read(call.part, call.command, &call.params)? {
        Command::Mux(command::Mux::Open(p)) => Command::Mux(command::Mux::Open(messages::api::MuxOpenParams { object: 0, ..p })),
        Command::Chat(command::Chat::Open(p)) => Command::Chat(command::Chat::Open(messages::api::ChatOpenParams { object: 0, ..p })),
        Command::Files(command::Files::Open(p)) => Command::Files(command::Files::Open(messages::api::FilesOpenParams { object: 0, ..p })),
        Command::Git(command::Git::Open(p)) => Command::Git(command::Git::Open(messages::api::GitOpenParams { object: 0, ..p })),
        Command::Pty(command::Pty::Open(p)) => Command::Pty(command::Pty::Open(messages::api::PtyOpenParams { object: 0, ..p })),
        _ => return None,
    };
    Some((call.route, command.encoded()))
}

fn state_object(e: &Envelope) -> Option<(u64, u32)> {
    let Envelope::Notify(n) = e else { return None };
    let mut objects = Vec::new();
    Notify::objects(n.part,n.notify,&n.data,&mut |id| objects.push(id))?;
    match objects.as_slice() { [object] => Some((n.route,*object)), _ => None }
}

/// A recorded case's journal as its app links hold it, in their order: each link, how many rows it holds and whether
/// the last of them is the journal's finish (the case's journal ended as recorded).
pub fn journal(case: &Path) -> io::Result<Vec<(PathBuf, usize, bool)>> {
    links(case)?.into_iter().map(|link| {
        let rows = read(&link)?.1;
        let finish = matches!(rows.last(), Some((SystemRow::Finish, _)));
        Ok((link, rows.len(), finish))
    }).collect()
}

/// How long the app may wait on an answer the replay holds back before the case fails: the peer answers whatever it can
/// at once, so an answer held this long waits for frames the app will not send (it diverged) and the run would hang.
const STALL: std::time::Duration = std::time::Duration::from_secs(10);

/// How long the app may send nothing while a state report it has not sent holds the helper's frames, while its step
/// waits for subscriptions it has not sent, or while an answer waits for a same-turn cancel it has not sent: its UI
/// had no reason to make them in this run, and they are passed by.
const QUIET: std::time::Duration = std::time::Duration::from_secs(1);

/// The app's `start`-th helper start (from 0) of the recorded case in folder `case`, served on `input` and `output` as
/// `dispatch-helper local` serves its app: replay-peer's standard streams, the phone's linked entry's socket pair.
/// Ends with an error when the app waits on a held answer and sends nothing for STALL (it diverged). `fixture`: the app's
/// fixture socket and root (replay-peer's `--fixture-io`, as the helper's), which the recorded fixture I/O goes to.
pub fn serve(case: &Path, start: usize, fixture: Option<(&Path, &Path)>, input: impl std::io::Read + Send + 'static, output: impl std::io::Write) -> io::Result<()> {
    served(case, start, input, output, |_| None, None, fixture)
}

/// A pure typed helper operation can recompute secret result fields from the caller's actual input. Requests still
/// pass the ordinary strict matcher, and computed results must equal the recording after schema projection.
pub fn serve_with(case: &Path, start: usize, mut input: impl std::io::Read + Send + 'static, mut output: impl std::io::Write,
                  pure: fn(&Command) -> Option<Outcome>) -> io::Result<()> {
    served(case,start,input,output,pure,None,None)
}

pub fn serve_observed(case:&Path,start:usize,input:impl std::io::Read+Send+'static,output:impl std::io::Write,
    pure:fn(&Command)->Option<Outcome>,eof:Option<Box<dyn FnOnce()->io::Result<()>+Send>>)->io::Result<()> {
    served(case,start,input,output,pure,eof,None)
}

/// What the replay loop hears: the app's link, or one of the helper's fixture connections to the app (its stream).
enum Heard { Link(io::Result<Vec<u8>>), Fixture(String, io::Result<Vec<u8>>) }

/// The fixture requests due (`Peer::asked`) written to the app's fixture `socket`, each connection opened at its first
/// (its answers heard on `heard`) and ended once its recorded frames are all asked or answered, as the helper ended it.
fn ask(peer: &mut Peer, socket: Option<&Path>, connections: &mut BTreeMap<String, std::os::unix::net::UnixStream>,
       heard: &std::sync::mpsc::Sender<Heard>) -> io::Result<bool> {
    use std::io::Write;
    let due = peer.asked();
    for (stream, bytes) in &due {
        let socket = socket.ok_or_else(|| invalid("the recording asked the app's fixture: replay-peer needs --fixture-io".into()))?;
        if !connections.contains_key(stream) {
            let connection = std::os::unix::net::UnixStream::connect(socket)?;
            let (mut input, heard, name) = (connection.try_clone()?, heard.clone(), stream.clone());
            std::thread::spawn(move || {
                let mut chunk = vec![0; 1 << 16];
                for _ in 0.. {
                    let n = match std::io::Read::read(&mut input, &mut chunk) { Err(e) if e.kind() == io::ErrorKind::Interrupted => continue, n => n };
                    let end = matches!(n, Ok(0) | Err(_));
                    if heard.send(Heard::Fixture(name.clone(), n.map(|n| chunk[..n].to_vec()))).is_err() || end { break }
                }
            });
            connections.insert(stream.clone(), connection);
        }
        connections.get_mut(stream).expect("connected").write_all(bytes)?;
    }
    let over: Vec<String> = connections.keys().filter(|stream| peer.over_fixture(stream)).cloned().collect();
    for stream in over { let _ = connections.remove(&stream).expect("open").shutdown(std::net::Shutdown::Both); }
    Ok(!due.is_empty())
}

fn served(case:&Path,start:usize,mut input:impl std::io::Read+Send+'static,mut output:impl std::io::Write,
    pure:fn(&Command)->Option<Outcome>,eof:Option<Box<dyn FnOnce()->io::Result<()>+Send>>,fixture:Option<(&Path,&Path)>)->io::Result<()> {
    if let Some(session)=applications::session(case,pure)? { return applications::serve(session,start,input,output,eof) }
    let mut peer = Peer::open(case, start)?;
    if let Some((_, root)) = fixture && let Some(other) = peer.fixture_roots().into_iter().find(|&other| other != root.as_os_str().as_encoded_bytes()) {
        return Err(invalid(format!("the recording asked the fixture at {}, not at {}", String::from_utf8_lossy(other), root.display())));
    }
    let socket = fixture.map(|(socket, _)| socket);
    let mut connections = BTreeMap::new();
    let mut buffers = BTreeMap::<String, Vec<u8>>::new();
    // The app's calls not answered yet: while one waits, input that stops for STALL is a stall, not an idle app.
    let mut waiting = BTreeMap::new();
    let mut computed = BTreeMap::<(u64, u64), (u16, u16, Outcome)>::new();
    let mut write = |envelopes: Vec<Envelope>, waiting: &mut BTreeMap<(u64, u64), String>, computed: &mut BTreeMap<(u64, u64), (u16, u16, Outcome)>| -> io::Result<()> {
        let mut bytes = Vec::new();
        for mut envelope in envelopes {
            if let Envelope::Result(recorded) = &envelope {
                waiting.remove(&(recorded.route, recorded.call));
                if let Some((part, command, outcome)) = computed.remove(&(recorded.route, recorded.call)) {
                    let actual = Envelope::Result(EnvelopeResult { outcome, ..recorded.clone() });
                    if captures::public_envelope(&actual, Some((part, command)))? != envelope {
                        return Err(invalid("pure helper result differs from the recording".into()));
                    }
                    envelope = actual;
                }
            }
            messages::wire::sized(&mut bytes, |out| envelope.write(out))
        }
        output.write_all(&bytes)?;
        output.flush()
    };
    // The input on a thread of its own (and each fixture connection's on its own): the loop waits for it with a deadline.
    let (chunks, read) = std::sync::mpsc::channel::<Heard>();
    let fixtures = chunks.clone();
    macro_rules! send_and_resume {
        ($frames:expr) => {{
            let frames = $frames;
            peer.wrote(&frames);
            write(frames, &mut waiting, &mut computed)?;
            while ask(&mut peer, socket, &mut connections, &fixtures)? {
                let more = peer.resume()?;
                peer.wrote(&more);
                write(more, &mut waiting, &mut computed)?;
            }
        }};
    }
    send_and_resume!(peer.start()?);
    std::thread::spawn(move || {
        let mut chunk = vec![0; 1 << 16];
        for _ in 0.. {
            let n = match input.read(&mut chunk) { Err(e) if e.kind() == io::ErrorKind::Interrupted => continue, n => n };
            let end = matches!(n, Ok(0) | Err(_));
            if chunks.send(Heard::Link(n.map(|n| chunk[..n].to_vec()))).is_err() || end { break }
        }
    });
    let mut buffer = Vec::new();
    // When the app last sent anything, and anything but its heartbeat.
    let (mut heard, mut spoke) = (std::time::Instant::now(), std::time::Instant::now());
    for _ in 0.. {
        let wait = if peer.reporting() { QUIET.saturating_sub(spoke.elapsed()) } else { STALL.saturating_sub(heard.elapsed()) };
        let chunk = match read.recv_timeout(wait) {
            Ok(Heard::Link(chunk)) => { heard = std::time::Instant::now(); chunk? }
            Ok(Heard::Fixture(stream, chunk)) => {
                (heard, spoke) = (std::time::Instant::now(), std::time::Instant::now());
                send_and_resume!(fixture_heard(&mut peer, &mut buffers, &connections, stream, chunk)?);
                continue
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if peer.reporting() && spoke.elapsed() >= QUIET => {
                send_and_resume!(peer.quiet()?);
                continue
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if heard.elapsed() < STALL => continue,
            // The app owes its fixture's recorded answer, which holds the helper's frames after it.
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if let Some((stream, record)) = peer.awaited().first() =>
                return Err(io::Error::new(io::ErrorKind::TimedOut, format!("stalled: the app's fixture did not give the answer recorded at record {record} ({stream}) while {}", peer.expected()))),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if !waiting.is_empty() =>
                return Err(io::Error::new(io::ErrorKind::TimedOut, format!("stalled: the app waits for the answer to call {:?} while {}; held steps: {:?}; recorded request/result: {:?}; pending cancellations: {:?}; required before held step (count, first 16): {:?}", waiting.first_key_value().unwrap(), peer.expected(),peer.held.iter().map(described).collect::<Vec<_>>(),
                    peer.taken.iter().filter(|(_,call)|waiting.first_key_value().is_some_and(|(id,_)|*id==(call.route,call.call))).take(8).map(|(index,call)|{
                        let Some(Envelope::Call(recorded))=&peer.frames[*index].envelope else{unreachable!()};
                        (call.route,recorded.call,peer.frames[*index].expected.record,peer.results.get(&(recorded.route,recorded.call)).map(|&index|(peer.frames[index].expected.record,peer.frames[index].done)))
                    }).collect::<Vec<_>>(), peer.segment().iter().filter_map(|&index| {
                        let Some(Envelope::Cancel(cancel)) = &peer.frames[index].envelope else { return None };
                        let id = (cancel.route, cancel.call);
                        Some((id, peer.frames[index].expected.record, peer.requests.get(&id).map(|&at| peer.frames[at].expected.record),
                            peer.states.contains(&id), peer.calls.get(&id), peer.members.iter().filter(|(route, numbers, _)| *route == cancel.route && numbers.contains(&cancel.call))
                                .map(|(_, _, lives)| lives.iter().copied().collect::<Vec<_>>()).collect::<Vec<_>>()))
                    }).collect::<Vec<_>>(), peer.frames.iter().position(|f| f.read && !f.done && matches!(&f.envelope, Some(Envelope::Call(c)) if system(c) && c.command == commands::SystemStep::ID)).filter(|_| !peer.held.is_empty()).map(|at| {
                        let required = (0..at).filter(|&i| peer.required(i, true)).collect::<Vec<_>>();
                        (required.len(), required.into_iter().take(16).map(|i| (peer.frames[i].expected.record,
                            peer.frames[i].envelope.as_ref().map(captures::label), peer.observations.contains(&i),
                            peer.frames[i].envelope.as_ref().and_then(|e| match e { Envelope::Call(c) => io(c).map(|p| p.kind), _ => None }))).collect::<Vec<_>>())
                    })))),
            // An idle app with nothing to answer: another STALL.
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => { heard = std::time::Instant::now(); continue }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        };
        if chunk.is_empty() { break }
        buffer.extend_from_slice(&chunk);
        for envelope in Peer::envelopes(&mut buffer)? {
            if !heartbeat(&envelope) { spoke = std::time::Instant::now() }
            let call = match &envelope { Envelope::Call(call) => Some(call.clone()), _ => None };
            let replies = peer.send(envelope)?;
            if let Some(call) = call {
                // Temporary: identify the owner of a stalled accepted call without its private parameters.
                waiting.insert((call.route, call.call), captures::label(&Envelope::Call(call.clone())));
                if let Some(outcome) = Command::read(call.part, call.command, &call.params).as_ref().and_then(pure) {
                    computed.insert((call.route, call.call), (call.part, call.command, outcome));
                }
            }
            peer.wrote(&replies);
            write(replies, &mut waiting, &mut computed)?;
            while ask(&mut peer, socket, &mut connections, &fixtures)? {
                let more = peer.resume()?;
                peer.wrote(&more);
                write(more, &mut waiting, &mut computed)?;
            }
        }
        // The recorded helper ended on its own (killed: a test's SIGKILL), not at the app's close: so does this one.
        if peer.died() { break }
    }
    // A fixture answer the app gave before its link ended may still be on its way (another connection, another thread):
    // heard before the end is judged. What the link would answer then has no one to go to.
    for _ in 0.. {
        if peer.awaited().is_empty() { break }
        match read.recv_timeout(STALL) {
            Ok(Heard::Fixture(stream, chunk)) => { fixture_heard(&mut peer, &mut buffers, &connections, stream, chunk)?; }
            Ok(Heard::Link(_)) => continue,
            Err(_) => break,
        }
    }
    // The helper's fixture connections end with it (their readers hold the same sockets).
    for connection in connections.values() { let _ = connection.shutdown(std::net::Shutdown::Both); }
    peer.finish()
}

/// A chunk the app's fixture sent on connection `stream` (empty or failed: it ended it): its whole frames, each the answer
/// recorded there (`Peer::answered_fixture`), and what the link lets go after them. Ending while it owes an answer the
/// recording has diverges; a connection the replay already ended is over.
fn fixture_heard(peer: &mut Peer, buffers: &mut BTreeMap<String, Vec<u8>>, connections: &BTreeMap<String, std::os::unix::net::UnixStream>,
                 stream: String, chunk: io::Result<Vec<u8>>) -> io::Result<Vec<Envelope>> {
    if !connections.contains_key(&stream) { return Ok(Vec::new()) }
    let chunk = chunk?;
    if chunk.is_empty() {
        if let Some((_, record)) = peer.awaited().into_iter().find(|(owing, _)| *owing == stream) {
            return Err(invalid(format!("record {record}: the app's fixture ended {stream} before the recorded answer")));
        }
        return Ok(Vec::new());
    }
    let buffer = buffers.entry(stream.clone()).or_default();
    buffer.extend_from_slice(&chunk);
    let mut out = Vec::new();
    for envelope in Peer::envelopes(buffer)? { out.extend(peer.answered_fixture(&stream, &envelope)?); }
    Ok(out)
}

impl Peer {
    /// The n-th helper start of the recorded case `case`.
    pub fn open(case: &Path, start: usize) -> io::Result<Self> {
        let links = inputs(case)?;
        let path = links.get(start).ok_or_else(|| invalid(format!("{}: the recording has no helper start {start}", case.display())))?;
        let (mut rows, mut offset, mut values, mut streams) = (Vec::new(), 0, Vec::new(), BTreeMap::new());
        let (mut clocks,mut origin)=(Vec::new(),None);
        for (n, link) in links.iter().enumerate() {
            let (frames, own) = link.read(false)?;
            if n < start { offset += own.len() }
            rows.extend(own);
            add(&mut streams, &frames, n == start);
            // The values the app made over the whole case (its helper starts in order): it asks for them once, at its begin.
            values.extend(frames.iter().filter(|f| f.read).filter_map(|f| match &f.envelope { Some(Envelope::Call(c)) => io(c), _ => None }));
            // Clock observations and causal steps share the capture's nanosecond clock.
            // These are replay metadata in the existing values response, never new recorded calls.
            let anchors=frames.iter().filter(|frame|frame.read).filter_map(|frame|{
                let Some(Envelope::Call(call))=&frame.envelope else{return None};
                let value=io(call)?;
                if !value.kind.starts_with("value.date."){return None}
                let nodes=&value.result?.nodes;
                let [node]=nodes.as_slice() else{return None};
                let date=match node.kind {
                    messages::api::SystemKind::REAL=>node.real?,
                    messages::api::SystemKind::SIGNED=>node.signed? as f64,
                    messages::api::SystemKind::UNSIGNED=>node.number? as f64,
                    _=>return None,
                };
                date.is_finite().then_some((frame.expected.entry.clock,date))
            }).collect::<Vec<_>>();
            let initial=origin.is_none();
            if initial {origin=anchors.first().map(|(_,date)|*date);}
            let completed: BTreeMap<_,_>=frames.iter().filter(|frame|!frame.read).filter_map(|frame|match &frame.envelope {
                Some(Envelope::Result(result))=>Some(((result.route,result.call),frame.expected.entry.clock)),_=>None,
            }).collect();
            for frame in frames.iter().filter(|frame|frame.read) {
                let Some(Envelope::Call(call))=&frame.envelope else{continue};
                if !system(call)||call.command!=commands::SystemStep::ID{continue}
                let step=messages::api::SystemStepParams::decode(&call.params).ok_or_else(||invalid("clock step does not read".into()))?;
                let clock=completed.get(&(call.route,call.call)).copied().unwrap_or(frame.expected.entry.clock);
                let at=anchors.partition_point(|(at,_)|*at<=clock).saturating_sub(1);
                let anchor=anchors.get(at).copied();
                let date=anchor.map(|(at,date)|date+(clock as f64-at as f64)/1_000_000_000.0);
                if initial&&let Some(date)=date {origin=Some(origin.map_or(date,|held|held.min(date)));}
                clocks.push(SystemCallParams{kind:"replay.clock.step".into(),value:Some(messages::api::SystemValue{nodes:vec![messages::api::SystemNode{
                    kind:messages::api::SystemKind::STRING,text:Some(step.name),..Default::default()
                }]}),result:Some(messages::api::SystemValue{nodes:vec![messages::api::SystemNode{
                    kind:if date.is_some(){messages::api::SystemKind::REAL}else{messages::api::SystemKind::NULL},real:date,..Default::default()
                }]}),..Default::default()});
            }
        }
        if let Some(date)=origin {
            values.push(SystemCallParams{kind:"replay.clock.start".into(),result:Some(messages::api::SystemValue{nodes:vec![messages::api::SystemNode{
                kind:messages::api::SystemKind::REAL,real:Some(date),..Default::default()
            }]}),..Default::default()});
        }
        values.extend(clocks);
        adopt(&mut streams);
        // What the app counts its operations against (SystemValues): an outcome on a later start is its start's.
        adopted_into(&mut values, |p| p);
        let (frames, _, fixture) = path.streams(false)?;
        Ok(Self { values, streams, observed:path.epoch.is_some(), fixture, ..Self::at(frames, rows, offset) })
    }

    #[cfg(test)]
    fn new(frames: Vec<Frame>, rows: Vec<(SystemRow, u64)>) -> Self { Self::at(frames, rows, 0) }

    /// A link's `frames` whose journal rows begin at row `offset` of the case's journal (`rows`: all of the case's).
    fn at(frames: Vec<Frame>, rows: Vec<(SystemRow, u64)>, offset: usize) -> Self {
        let mut states: BTreeSet<(u64, u64)> = frames.iter().filter_map(|f| match &f.envelope { Some(Envelope::Call(c)) if f.read && key(c).is_some() && Command::report(c.part, c.command) => Some((c.route, c.call)), _ => None }).collect();
        // The routes the helper ended (ssh.ended), and the app's ssh.close of one recorded after its end: the helper only
        // releases an ended route then (parts/ssh.rs), so whether the app sent it, before or after that end reached it,
        // was timing. Such a close is passed by when the app does not send it, as a state report is.
        let mut ended_routes = BTreeSet::new();
        for f in &frames {
            match &f.envelope {
                Some(Envelope::Notify(n)) if !f.read => if let Some(Notify::Ssh(messages::api::notify::Ssh::Ended(e))) = Notify::read(n.part, n.notify, &n.data) { ended_routes.insert(e.route); },
                Some(Envelope::Call(c)) if f.read && ssh_close(c).is_some_and(|route| ended_routes.contains(&route)) => { states.insert((c.route, c.call)); }
                _ => {}
            }
        }
        let journal = |f: &Frame| match &f.envelope { Some(Envelope::Call(c)) if f.read && system(c) && ![commands::SystemClose::ID, commands::SystemStep::ID].contains(&c.command) => Some(c.clone()), _ => None };
        let opens: BTreeMap<u64, (usize, SystemOpenParams)> = frames.iter().enumerate().filter_map(|(i, f)| journal(f).and_then(|c| open(&c)).map(|p| (p.ticket, (i, p)))).collect();
        // Each frame's place in the case's journal: the rows before it.
        let mut before: Vec<usize> = frames.iter().scan(offset, |n, f| { let at = *n; *n += usize::from(journal(f).is_some_and(|c| row_kind(&c))); Some(at) }).collect();
        before.push(offset + frames.iter().filter(|f| journal(f).is_some_and(|c| row_kind(&c))).count());
        // The case's journal in order, a ticket being its latest open's: each row's open (where its lifetime began, and
        // whether it observes), the asks by kind and input with the row answering each (a ticket's first row after its
        // ask), the lifetimes open where this link starts.
        let (mut watched, mut opening, mut asks, mut replies, mut pending, mut lives, mut renderers) =
            (BTreeMap::new(), Vec::with_capacity(rows.len()), BTreeMap::<(String, Vec<u8>), Vec<usize>>::new(), BTreeMap::new(), BTreeMap::new(), BTreeMap::new(), BTreeSet::new());
        for (n, (row, _)) in rows.iter().enumerate() {
            let Some(t) = ticketed(row) else { opening.push(None); continue };
            if matches!(row, SystemRow::Input(p) if p.kind == "in.connect") { renderers.insert(t); }
            if let SystemRow::Open(p) = row {
                watched.insert(t, (n, observes(p)));
                if observes(p) { asks.entry((p.kind.clone(), p.input.clone())).or_default().push(n); pending.insert(t, n); }
                else if n < offset { lives.insert(t, (n, p.clone())); }
            } else {
                if event(row).is_some() && let Some(ask) = pending.remove(&t) { replies.insert(ask, n); }
                if ends(row) && n < offset { lives.remove(&t); }
            }
            opening.push(watched.get(&t).copied());
        }
        let mut lives: Vec<(usize, SystemOpenParams)> = lives.into_values().collect();
        lives.sort_by_key(|(n, _)| *n);
        // Observations (their opens, the rows of their tickets) and a renderer's drawing and typing, with their results.
        let drawn = |row: &SystemRow| matches!(row, SystemRow::Output(p) if renderers.contains(&p.ticket) && ["out.input", "out.slave.wire"].contains(&p.kind.as_str()));
        let numbers: BTreeSet<u64> = frames.iter().zip(&before)
            .filter_map(|(f, &n)| journal(f).filter(|c| io(c).is_some() || opening[n].is_some_and(|(_, observes)| observes) || drawn(&rows[n].0))).map(|c| c.call).collect();
        let values = frames.iter().filter(|f| f.read).filter_map(|f| match &f.envelope { Some(Envelope::Call(c)) => io(c), _ => None }).collect();
        let mut streams = BTreeMap::new();
        add(&mut streams, &frames, true);
        let steps: Vec<(usize, Option<usize>)> = opens.values().filter(|(_, p)| p.kind == "open.step")
            .map(|(i, p)| (*i, (i + 1..frames.len()).find(|&k| journal(&frames[k]).is_some_and(|c| row(&c) && ticket(&c) == Some(p.ticket))))).collect();
        // The app's receipts count what it received of the link but the answers to its own notes, and the act outcomes
        // paired() folded (it had them when it recorded).
        let notes: BTreeSet<(u64, u64)> = frames.iter().filter_map(|f| match &f.envelope {
            Some(Envelope::Call(c)) if f.read && io(c).is_some_and(|p| p.kind.starts_with("replay.application.") || p.kind.starts_with("replay.check")) => Some((c.route, c.call)),
            _ => None,
        }).collect();
        let mut position = 0;
        let mut received = BTreeMap::new();
        for (i, f) in frames.iter().enumerate() {
            position += f.folded;
            if !f.read && f.envelope.is_some() && !matches!(&f.envelope, Some(Envelope::Result(r)) if notes.contains(&(r.route, r.call))) { position += 1; received.insert(position, i); }
        }
        let ends = frames.iter().enumerate().filter_map(|(i, f)| match &f.envelope {
            Some(Envelope::Call(c)) if f.read => io(c).filter(|p| p.kind == "replay.application.end")
                .map(|p| (i, receipt(&p).and_then(|r| received.range(..=r).next_back().map(|(_, &k)| k)))),
            _ => None,
        }).collect();
        let observations = frames.iter().enumerate().filter(|(_, f)| match &f.envelope {
            // An action's call holds what the helper recorded after it; its recorded answer is given from its stream.
            // An outcome whose start went on an earlier helper start (`adopt`): the app's replay asks for it there.
            Some(Envelope::Call(c)) if f.read => system(c) && numbers.contains(&c.call) && (f.adopted || io(c).is_none_or(|p| observation(&p))),
            Some(Envelope::Result(r)) if !f.read => r.route == 0 && numbers.contains(&r.call),
            _ => false,
        }).map(|(i, _)| i).collect();
        // A step's window counts from the journal's seed before it (a case's own, or a test's journal inside the case); it
        // holds the inputs of lifetimes opened before it, not the check's own (opened inside it: held, the check would wait
        // on them forever).
        let windows = (0..frames.len()).filter_map(|i| {
            let c = journal(&frames[i])?;
            let Some(Command::System(command::System::Answer(p))) = Command::read(c.part, c.command, &c.params) else { return None };
            let (step, open) = opens.get(&p.ticket)?;
            if open.kind != "open.step" { return None }
            let (mark, end) = (wake(&p.value, "mark")?, wake(&p.value, "end")?);
            let seed = (0..i).rev().find(|&j| journal(&frames[j]).is_some_and(|c| c.command == commands::SystemSeed::ID)).map_or(0, |j| before[j]);
            let inside: Vec<usize> = (0..i).filter(|&k| journal(&frames[k]).is_some_and(|c| row(&c)) && (seed + mark..seed + end).contains(&before[k])
                && opening[before[k]].is_none_or(|(open, _)| open < seed + mark)).collect();
            (!inside.is_empty()).then_some((*step, inside))
        }).collect();
        let (mut results, mut commands, mut requests, mut shapes, mut keys, mut kinds) =
            (BTreeMap::new(), BTreeMap::new(), BTreeMap::new(), BTreeMap::<Shape, Vec<usize>>::new(), BTreeMap::<Key, Vec<usize>>::new(), BTreeMap::<String, Vec<usize>>::new());
        for (i, f) in frames.iter().enumerate() {
            match (&f.envelope, f.read) {
                (Some(Envelope::Result(r)), false) => { results.entry((r.route, r.call)).or_insert(i); }
                (Some(e), true) => {
                    shapes.entry(shape(e)).or_default().push(i);
                    let Envelope::Call(c) = e else { continue };
                    commands.insert((c.route, c.call), (c.part, c.command));
                    requests.insert((c.route, c.call), i);
                    if let Some(k) = key(c) { keys.entry(k).or_default().push(i) }
                    if system(c) && let Some(p) = open(c) { kinds.entry(p.kind).or_default().push(i) }
                }
                _ => {}
            }
        }
        let cancelled = frames.iter().enumerate().filter_map(|(i, f)| match &f.envelope {
            Some(Envelope::Cancel(c)) if f.read && results.get(&(c.route,c.call)).is_some_and(|&end| i<end) => Some((c.route,c.call)),
            _ => None,
        }).collect();
        // The app cancels only what it has not heard back, whether or not the helper had written the answer by then.
        let inert: BTreeSet<(u64, u64)> = frames.iter().filter_map(|f| match &f.envelope {
            Some(Envelope::Cancel(c)) if f.read => Some((c.route, c.call)),
            _ => None,
        }).collect();
        let turns = frames.iter().enumerate().filter_map(|(i, f)| {
            let Some(Envelope::Cancel(c)) = &f.envelope else { return None };
            if !f.read || !inert.contains(&(c.route, c.call)) { return None }
            let at = (0..i).rev().find(|&k| frames[k].read && matches!(&frames[k].envelope, Some(Envelope::Call(call)) if (call.route, call.call) == (c.route, c.call)))?;
            (frames[at].expected.entry.clock == f.expected.entry.clock && frames[at + 1..i].iter().all(|f| f.read)).then_some((i, at))
        }).collect();
        // Equal opens whose objects are open at the same time (the app's last call naming an object ends it here).
        let (mut opens, mut last) = (BTreeMap::<(u64, Vec<u8>), Vec<(usize, u32)>>::new(), BTreeMap::<u32, usize>::new());
        for (i, f) in frames.iter().enumerate().filter(|(_, f)| f.read) {
            let Some(Envelope::Call(c)) = &f.envelope else { continue };
            if let (Some(key), Some(object)) = (anonymous(c), subscription(c)) { opens.entry(key).or_default().push((i, object)); }
            Command::objects(c.part, c.command, &c.params, &mut |id| { last.insert(id, i); });
        }
        let mut twins = BTreeSet::new();
        for objects in opens.into_values() {
            for (k, &(at, object)) in objects.iter().enumerate() {
                if let Some(&(_, other)) = objects[k + 1..].iter().find(|&&(next, _)| last.get(&object).is_some_and(|&end| next < end)) { twins.extend([object, other]); }
            }
        }
        let (mut streamed, mut stream_of) = (BTreeMap::<u64, Vec<usize>>::new(), BTreeMap::new());
        let opened: BTreeMap<u64, SystemOpenParams> = frames.iter().filter_map(|f| journal(f).and_then(|c| open(&c))).map(|p| (p.ticket, p)).collect();
        for (i, f) in frames.iter().enumerate() {
            let Some(c) = journal(f) else { continue };
            if !(open(&c).is_some() || row(&c) || c.command == commands::SystemOutput::ID) { continue }
            let Some(t) = ticket(&c) else { continue };
            if !opened.get(&t).is_some_and(|p| !observes(p) && p.kind != "open.step") || renderers.contains(&t) && drawn(&rows[before[i]].0) { continue }
            streamed.entry(t).or_default().push(i);
            stream_of.insert(i, t);
            if let Some(&result) = results.get(&(c.route, c.call)) { stream_of.insert(result, t); }
        }
        let mains: Vec<usize> = (0..frames.len()).filter(|i| !stream_of.contains_key(i)).collect();
        let call = |i: usize| match &frames[i].envelope { Some(Envelope::Call(c)) => Some((c.route, c.call)), _ => None };
        let stepped: BTreeMap<usize, usize> = steps.iter().flat_map(|&(open, row)| [Some(open), row].into_iter().flatten().map(move |i| (i, open)))
            .flat_map(|(i, open)| [Some(i), call(i).and_then(|k| results.get(&k).copied())].into_iter().flatten().map(move |i| (i, open))).collect();
        Self { frames, rows, calls: BTreeMap::new(), members: Vec::new(), objects: BTreeMap::new(), aliases: BTreeMap::new(), runs: BTreeMap::new(), taken: Vec::new(), sent: Vec::new(), ended: false, observed:false, completed: BTreeSet::new(), states, ended_routes,
            given: BTreeSet::new(), tickets: BTreeMap::new(), ticket_aliases: BTreeMap::new(), observations, renderers, typed: BTreeMap::new(), steps, stepped, asked: BTreeSet::new(), last: BTreeMap::new(), unseen: BTreeSet::new(),
            origins:BTreeMap::new(),owners:BTreeMap::new(),ends, noting: BTreeSet::new(), received: 0, wired: 0, landed: BTreeMap::new(), noted: BTreeMap::new(), windows, freed: BTreeSet::new(), armed: None, results, cancelled, inert, turns, beyond: 0, let_go: BTreeSet::new(), deferred: BTreeSet::new(), twins, commands, requests, shapes, keys, kinds, front: std::cell::Cell::new(0),
            before, asks, replies, lives: lives.into_iter().map(|(_, p)| p).collect(), streamed, unfinished: BTreeMap::new(), acted: 0, mains, stream_of, values, streams, drift: BTreeMap::new(), held: Vec::new(), openings: BTreeSet::new(), extra: BTreeSet::new(), fixture: Vec::new(), keyed: BTreeSet::new() }
    }

    /// What the helper sent before the app's first frame.
    pub fn start(&mut self) -> io::Result<Vec<Envelope>> { self.emit() }

    /// The app's frame: what the helper sent after it, as recorded.
    /// The app's frame: what it is answered with, then a held step this may have freed.
    fn send_owned(&mut self, envelope: Envelope, caller: CallerOwner) -> io::Result<Vec<Envelope>> {
        if let Envelope::Call(call)=&envelope {self.owners.insert((call.route,call.call),caller);}
        self.send(envelope)
    }

    fn owned(&self, recorded:&EnvelopeCall, live:&EnvelopeCall)->bool {
        self.owners.get(&(live.route,live.call)).is_none_or(|owner|self.origins.get(&(recorded.route,recorded.call))==Some(owner))
    }

    pub fn send(&mut self, envelope: Envelope) -> io::Result<Vec<Envelope>> {
        let out = self.deliver(envelope)?;
        self.settled(out)
    }

    /// `out`, then what it and a held step it may have freed let go.
    fn settled(&mut self, mut out: Vec<Envelope>) -> io::Result<Vec<Envelope>> {
        out.extend(self.initial()?);
        out.extend(self.step()?);
        let mut at = 0;
        for _ in 0.. {
            let before = self.completed.len();
            for envelope in &out[at..] {
                if let Envelope::Result(r) = envelope && r.route != 0 { self.completed.insert((r.route, r.call)); }
            }
            at = out.len();
            if before == self.completed.len() { break }
            out.extend(self.emit()?);
            out.extend(self.step()?);
        }
        Ok(out)
    }

    fn unanswered(&self,envelope:&Envelope)->Option<usize>{
        if !self.observed{return None}
        let(index,_)=self.candidate(envelope)?;
        let Some(Envelope::Call(call))=&self.frames[index].envelope else{return None};
        (!self.results.contains_key(&(call.route,call.call))).then_some(index)
    }

    fn deliver(&mut self, envelope: Envelope) -> io::Result<Vec<Envelope>> {
        if heartbeat(&envelope) { return Ok(Vec::new()) }
        // The app went on after a same-turn call without its cancel: that cancel holds nothing any more.
        let went = self.turns.iter().filter(|&(&cancel, &call)| self.frames[call].done && !self.frames[cancel].done
            && !matches!((&envelope, &self.frames[cancel].envelope), (Envelope::Cancel(_), Some(Envelope::Cancel(_))))).map(|(&cancel, _)| cancel).collect::<Vec<_>>();
        for cancel in went { self.turns.remove(&cancel); }
        // A recorded unanswered attempt must reach its real EOF, not a prior run's virtual ACK or a pure answer.
        if self.unanswered(&envelope).is_some_and(|index|self.segment().contains(&index)){
            let reply=self.take(&envelope)?;return Ok(reply.into_iter().chain(self.emit()?).collect())
        }
        if let Envelope::Call(call) = &envelope && system(call) && let Some(reply) = self.journal(call)? { return Ok(reply) }
        // A keyed call joins its key's run until the run reached its recorded last value, and after that while the
        // segment has no newer recorded call with that key (the helper's frames after a run go out at its first call).
        if let Envelope::Call(call) = &envelope && let Some(sent) = self.rename(call, None).map(|(sent, _)| sent)
            && let Some(run) = key(&sent) && self.runs.contains_key(&run)
            && (!self.reached(&run) || !self.keys.get(&run).is_some_and(|keyed| keyed.iter().any(|&i| i < self.reach() && !self.frames[i].done)))
            && let Some(open) = self.runs.get_mut(&run) {
            let outcome = open.outcome.clone().map(|outcome| Envelope::Result(EnvelopeResult { route: call.route, call: call.call, outcome }));
            open.sent = EnvelopeCall { call: call.call, ..sent };
            self.keyed.insert((call.route, call.call));
            if let Some((_, _, lives)) = self.members.last_mut().filter(|(r, recorded, _)| *r == call.route && recorded.contains(&open.number)) { lives.insert(call.call); }
            return Ok(outcome.into_iter().collect());
        }
        // A test's step goes on once the app did everything the recording did before it: held until then.
        if let Envelope::Call(call) = &envelope && system(call) && call.command == commands::SystemStep::ID {
            self.held.push(envelope);
            return Ok(Vec::new());
        }
        // The app's close (System.close) comes where the recording's did, once everything the app did before it there
        // was done: closing earlier is a divergence (the app left out what it did then).
        if let Envelope::Call(call) = &envelope && system(call) && call.command == commands::SystemClose::ID {
            let at = self.frames.iter().position(|f| f.read && matches!(&f.envelope, Some(Envelope::Call(c)) if system(c) && c.command == commands::SystemClose::ID));
            let Some(at) = at else { return Err(self.differs(&described(&envelope))) };
            self.unsent(at, None)?;
            if let Some(left) = (0..at).find(|&i| self.required(i, false)) {
                let f = &self.frames[left];
                return Err(invalid(format!("record {} ({} ns): closed before the recording did: expected {}", f.expected.record, f.expected.entry.clock,
                    f.envelope.as_ref().map_or("close".into(), described))));
            }
        }
        if let Envelope::Call(call) = &envelope && let Some(route) = ssh_close(call) {
            self.unsent(self.frames.len(), Some(route))?;
        }
        let reply = self.take(&envelope)?;
        Ok(reply.into_iter().chain(self.emit()?).collect())
    }

    /// Where the helper's fixture I/O holds the link: the place of its first frame not done (a request not asked yet, an
    /// answer the app has not given). The helper wrote its link frames recorded after it once it had asked or heard there
    /// (they may say what the answer was): none goes before.
    fn fence(&self) -> usize { self.fixture.iter().find(|f| !f.done).map_or(usize::MAX, |f| f.at) }

    /// The helper's fixture requests due now, each its connection's stream and frame, in recorded order: the link is where
    /// the helper wrote it (every frame recorded before it done) and the app gave every fixture answer recorded before it
    /// (a request of the helper's is made of the answers before it: Git's environment, then the program it trusts, then
    /// the run).
    pub fn asked(&mut self) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        for index in 0..self.fixture.len() {
            if self.fixture[index].done { continue }
            if self.fixture[index].read || self.first() < self.fixture[index].at { break }
            let f = &mut self.fixture[index];
            f.done = true;
            if let Event::Write(bytes, _) = &f.expected.entry.event { out.push((f.expected.entry.stream.clone(), bytes.clone())) }
        }
        out
    }

    /// What the link lets go now (the helper's fixture I/O went on): as after the app's frame.
    pub fn resume(&mut self) -> io::Result<Vec<Envelope>> {
        let out = self.emit()?;
        self.settled(out)
    }

    /// The app's fixture frame on connection `stream`: the answer recorded there it gives (its first not given yet to the
    /// same call), which it must equal; then what the link lets go.
    pub fn answered_fixture(&mut self, stream: &str, envelope: &Envelope) -> io::Result<Vec<Envelope>> {
        let entry = Entry { stream: stream.into(), ..frame(true, envelope) };
        let id = |e: &Envelope| match e { Envelope::Result(r) => Some((r.route, r.call)), _ => None };
        let recorded = |f: &Fixture| match &f.expected.entry.event { Event::Read(bytes, _) => Peer::envelopes(&mut bytes.clone()).ok().and_then(|e| e.into_iter().next()), _ => None };
        let Some(index) = self.fixture.iter().position(|f| f.read && !f.done && f.expected.entry.stream == stream && recorded(f).as_ref().and_then(id) == id(envelope)) else {
            return Err(invalid(format!("the app's fixture answered {} on {stream}, which the recording does not have", described(envelope))))
        };
        let f = &self.fixture[index];
        if !f.expected.matches(&entry) {
            return Err(invalid(format!("record {} ({} ns): the app's fixture answered {}, recorded {}", f.expected.record, f.expected.entry.clock,
                described(envelope), recorded(f).as_ref().map_or("nothing".into(), described))))
        }
        self.fixture[index].done = true;
        self.resume()
    }

    /// The fixture connections whose recorded answer the app has not given though it was asked, each with what it owes first.
    pub fn awaited(&self) -> Vec<(String, u64)> {
        let asked: BTreeSet<&str> = self.fixture.iter().filter(|f| !f.read && f.done).map(|f| f.expected.entry.stream.as_str()).collect();
        let mut out: Vec<(String, u64)> = Vec::new();
        for f in self.fixture.iter().filter(|f| f.read && !f.done && asked.contains(f.expected.entry.stream.as_str())) {
            if !out.iter().any(|(stream, _)| *stream == f.expected.entry.stream) { out.push((f.expected.entry.stream.clone(), f.expected.record)) }
        }
        out
    }

    /// Whether every recorded frame of fixture connection `stream` was asked or answered: the helper ended it there.
    pub fn over_fixture(&self, stream: &str) -> bool { self.fixture.iter().all(|f| f.done || f.expected.entry.stream != stream) }

    /// The roots the recorded fixture connections name (the helper's `--fixture-io` root).
    pub fn fixture_roots(&self) -> BTreeSet<&[u8]> { self.fixture.iter().map(|f| f.root.as_slice()).collect() }

    /// The app's held step, answered once every app frame the recording had before its step was done.
    fn step(&mut self) -> io::Result<Vec<Envelope>> {
        let Some(mut envelope) = self.held.first().cloned() else { return Ok(Vec::new()) };
        let step = |f: &Frame| f.read && matches!(&f.envelope, Some(Envelope::Call(c)) if system(c) && c.command == commands::SystemStep::ID);
        let at = self.frames.iter().position(|f| !f.done && step(f));
        // The app's steps on a link that recorded none: a runtime's helper after its case's lease went to the journal
        // helper, recorded before the app marked its steps there too (AppReplay.step). That recording orders nothing
        // on this link by the test's steps: each is answered as it comes. So is the teardown's step on such a link
        // recorded before the teardown went there too (AppReplay.teardown): none of its steps is the teardown.
        let named = |f: &Frame, name: &str| step(f) && matches!(&f.envelope, Some(Envelope::Call(c))
            if messages::api::SystemStepParams::decode(&c.params).is_some_and(|p| p.name == name));
        let teardown = matches!(&envelope, Envelope::Call(c) if messages::api::SystemStepParams::decode(&c.params).is_some_and(|p| p.name == "teardown"));
        if at.is_none() && (!self.frames.iter().any(step) || teardown && !self.frames.iter().any(|f| named(f, "teardown")))
            && let Envelope::Call(call) = &envelope {
            let reply = Envelope::Result(EnvelopeResult { route: call.route, call: call.call, outcome: Outcome::Ok(Vec::new()) });
            self.held.remove(0);
            return Ok(std::iter::once(reply).chain(self.emit()?).collect());
        }
        let Some(at) = at else { return Err(self.differs(&described(&envelope))) };
        // A source location is diagnostic (the upstream test's step is identified by order). Keep its filename and
        // named barriers exact, and validate this next step before `take` can find a later step with the same name.
        if let (Envelope::Call(call), Some(Envelope::Call(recorded))) = (&mut envelope, &self.frames[at].envelope) {
            let mut p = messages::api::SystemStepParams::decode(&call.params).ok_or_else(|| invalid("system.step that does not read".into()))?;
            let original = messages::api::SystemStepParams::decode(&recorded.params).expect("a recorded step reads");
            if let (Some((file, line)), Some((other, end))) = (p.name.rsplit_once(':'), original.name.rsplit_once(':'))
                && file == other && Path::new(file).extension().is_some() && !line.is_empty() && !end.is_empty()
                && line.bytes().all(|b| b.is_ascii_digit()) && end.bytes().all(|b| b.is_ascii_digit()) {
                p.name.clone_from(&original.name);
                call.params = p.encoded();
            }
            if p.name != original.name { return Err(self.differs(&described(&envelope))) }
        }
        // A subscription the app has not opened by a step recorded after it, whose object the recording closed before that
        // step (a view that never appeared: its tab was closed first), is passed by with its whole lifetime. One still open
        // there the app may open yet (a view appearing after the step): it is waited for as recorded.
        for index in (0..at).filter(|&i| self.unopened(i) && self.over(i, at)).collect::<Vec<_>>() { self.unsubscribed(index) }
        if (0..at).any(|i| self.required(i, true)) { return Ok(Vec::new()) }
        self.held.remove(0);
        let reply = self.take(&envelope)?;
        Ok(reply.into_iter().chain(self.emit()?).collect())
    }

    /// The app closed its link.
    /// Recorded frame `index` is one a step (`io`: its own I/O included) or the close needs done first: a call of the
    /// app's not taken, but a value it is given up front, a state report (sent when its UI does) and a result. The close
    /// leaves out its I/O too: one stream per kind and input over the case, whichever start carries it (a teardown's
    /// fixture calls after a stop), whose counts the app checks at its end (system.values).
    fn required(&self, index: usize, io_too: bool) -> bool {
        if self.stream_of.contains_key(&index) { return false }
        let f = &self.frames[index];
        let Some(Envelope::Call(c)) = &f.envelope else { return false };
        let own = io(c);
        // The app's replay notes are its own (a run begins, checks, registers as it goes), never owed to a step: only an
        // application's end is, and its receipt acknowledges it.
        f.read && !f.done && !f.adopted && !own.as_ref().is_some_and(|p| !io_too || p.kind.starts_with("value.") || observes_io(p) || p.kind.starts_with("replay.") && p.kind != "replay.application.end")
            && !(key(c).is_some() && Command::report(c.part, c.command)) && !self.refused(c.route, c.call)
            && !(ssh_close(c).is_some() && self.states.contains(&(c.route, c.call)))
    }

    /// The app's link ended: where the recording's did, or the replay diverged (it names the frame it expected).
    pub fn finish(&mut self) -> io::Result<()> {
        if let Some(&(_, record)) = self.awaited().first() {
            return Err(invalid(format!("record {record}: the app's link ended before its fixture gave the recorded answer")));
        }
        // What the helper would have asked the fixture past where the app ended its link is not asked (UI timing, as
        // `unsent`).
        for f in self.fixture.iter_mut().filter(|f| !f.done) {
            if !f.read { eprintln!("replay-peer relaxed: unasked fixture record {}", f.expected.record) }
            f.done = true;
        }
        if let Some((&at, _)) = self.stream_of.iter().find(|&(&i, _)| self.frames[i].read && !self.frames[i].done) {
            let f = &self.frames[at];
            return Err(invalid(format!("record {} ({} ns): a lifetime ended before its recording did: expected {}", f.expected.record, f.expected.entry.clock,
                f.envelope.as_ref().map_or("close".into(), described))));
        }
        for run in self.runs.keys().cloned().collect::<Vec<_>>() { self.settle(&run)? }
        self.emit()?;
        if !self.ended { self.unsent(self.frames.len(), None)?; self.emit()?; }
        if !self.ended { return Err(self.differs("close")) }
        Ok(())
    }

    /// Only background observations and view lifetimes may race teardown. A missing
    /// action is a divergence even when the case closes its route or ends the link.
    fn unsent(&mut self, before: usize, route: Option<u64>) -> io::Result<()> {
        for index in (0..before).filter(|&i| self.required(i, false)).collect::<Vec<_>>() {
            let frame = &self.frames[index];
            let Some(Envelope::Call(c)) = &frame.envelope else { continue };
            if system(c) || route.is_some_and(|r| r != c.route) { continue }
            if !background(c) {
                return Err(invalid(format!("record {}: closed route {} before {}", frame.expected.record, c.route, described(&Envelope::Call(c.clone())))));
            }
            eprintln!("replay-peer relaxed: unsent {}", described(&Envelope::Call(c.clone())));
            self.pass(index);
        }
        Ok(())
    }

    /// The recorded app frames before the next helper frame, not taken yet (keyed ones apart: `optional`).
    fn segment(&self) -> Vec<usize> {
        (self.first()..self.reach()).filter(|&i| !self.aside(i)).collect()
    }

    /// Recorded frame `index` is none the replay waits on now: done, optional, or held (it comes once freed, where it
    /// was recorded: `first` stays at it).
    fn aside(&self, index: usize) -> bool { self.frames[index].done || self.optional(index) || self.held(index) }

    /// The first recorded frame still to come (taken, given or passed by: not).
    fn first(&self) -> usize {
        // Frames before it never come again: done is final, and a keyed call's results stop being optional only as begin()
        // marks them done.
        let at = (self.front.get()..self.frames.len()).find(|&i| !self.frames[i].done && !self.optional(i)).unwrap_or(self.frames.len());
        self.front.set(at);
        at
    }

    /// Where the next helper frame or journal row to give is: the end of the app frames before it.
    fn reach(&self) -> usize {
        self.mains[self.after(self.first())..].iter().copied().find(|&i| !self.aside(i) && (!self.frames[i].read || self.ungiven(i))).unwrap_or(self.frames.len())
    }

    /// Recorded frame `index` is a journal row not given yet.
    fn ungiven(&self, index: usize) -> bool {
        matches!(&self.frames[index].envelope, Some(Envelope::Call(c)) if self.frames[index].read && row(c)) && !self.given.contains(&index)
    }

    /// The app's call `call` on `route` that the helper refused because the route was no longer open ("route N is not
    /// open": its ssh.close had been answered): it changed nothing there, and whether the app sends it at all is its own
    /// timing (a view moving to the next pane closes its old object on the ended route, or already knows the route ended).
    fn refused(&self, route: u64, call: u64) -> bool {
        route != 0 && self.results.get(&(route, call)).and_then(|&at| self.frames[at].envelope.as_ref())
            .is_some_and(|e| matches!(e, Envelope::Result(r) if matches!(&r.outcome, Outcome::Error(why) if *why == format!("route {route} is not open"))))
    }

    /// A recorded state report not taken, or the recorded result of one the app has not sent, or a call the helper
    /// refused on a route it had closed (`refused`), or an observation, or an inert cancel: none holds the helper's frames
    /// after it.
    fn optional(&self, index: usize) -> bool {
        if self.stream_of.contains_key(&index) { return true }
        let f = &self.frames[index];
        if matches!(&f.envelope, Some(Envelope::Cancel(c)) if f.read && self.inert.contains(&(c.route, c.call))) && !self.turns.contains_key(&index) { return true }
        if self.observed&&f.read&&matches!(&f.envelope,Some(Envelope::Call(call))if !self.results.contains_key(&(call.route,call.call))){return false}
        if self.observations.contains(&index) { return true }
        match &f.envelope {
            Some(Envelope::Cancel(c)) if f.read && c.route != 0 => self.results.get(&(c.route, c.call))
                .is_some_and(|&at| at < index && self.members.iter().find(|(route, recorded, _)| *route == c.route && recorded.contains(&c.call))
                    .map_or_else(|| self.calls.get(&(c.route, c.call)).is_some_and(|&call| self.completed.contains(&(c.route, call))),
                        |(_, _, live)| live.iter().all(|&call| self.completed.contains(&(c.route, call))))),
            Some(Envelope::Call(c)) if f.read => self.states.contains(&(c.route, c.call)) && (self.passed(index) || !selects(c)) || self.refused(c.route, c.call),
            Some(Envelope::Result(r)) if !f.read => (self.states.contains(&(r.route, r.call)) || self.refused(r.route, r.call)) && !self.calls.contains_key(&(r.route, r.call)),
            _ => false,
        }
    }

    /// Recorded state report `index`, not sent, holds nothing any more: the app went on to a frame recorded after it, or a
    /// waiting check let it go.
    fn passed(&self, index: usize) -> bool { self.beyond > index || self.let_go.contains(&index) }

    /// The app's frame taken by a recorded one of the segment (renumbered as recorded); a keyed call starts a run. One
    /// naming a twin object (`twins`) that the segment does not take swaps pairs first, before a frame further on takes
    /// it; any other no recorded frame takes may after swapping two object pairs nothing tells apart.
    fn take(&mut self, envelope: &Envelope) -> io::Result<Vec<Envelope>> {
        if let Envelope::Call(call) = envelope && self.twinned(call) && self.alike(call) && self.candidate(envelope).is_none_or(|(_, ahead)| ahead)
            && self.swap(call, true) && let Some(taken) = self.match_(envelope)? { return Ok(taken.into_iter().collect()) }
        if let Some(taken) = self.match_(envelope)? { return Ok(taken.into_iter().collect()) }
        if let Envelope::Call(call) = envelope && self.swap(call, false) && let Some(taken) = self.match_(envelope)? { return Ok(taken.into_iter().collect()) }
        if let Envelope::Call(call) = envelope && let Some(reply) = self.untaken(call) { return Ok(reply) }
        if let Envelope::Call(call) = envelope && let Some(reply) = self.unrecorded(call) { return Ok(reply) }
        // A cancel the recording lacks of a call the replay knows raced that call's answer (spec "Replays": app replay as the old
        // app's): a recorded answer still comes, the app drops it, as when a real cancel arrives too late. A keyed run's
        // call is one too: the run answers its last call when the recording's answer comes, so whether a state report
        // (a resize, a show) was still in flight when the app cancelled what it had in flight (its teardown) was timing.
        if let Envelope::Cancel(c) = envelope
            && (self.extra.contains(&(c.route, c.call)) || self.keyed.contains(&(c.route, c.call))
                || self.calls.iter().any(|(&(route, _), &live)| route == c.route && live == c.call)
                || self.members.iter().any(|(route, _, lives)| *route == c.route && lives.contains(&c.call))) {
            eprintln!("replay-peer relaxed: late {}", described(envelope));
            return Ok(Vec::new());
        }
        // The app's answer to a request the helper cancelled meanwhile, which the recording never answered (the two
        // crossed): ignored, as a late answer to a cancelled call is (spec "How protocol works?").
        if let Envelope::Result(r) = envelope
            && self.frames.iter().any(|f| !f.read && matches!(&f.envelope, Some(Envelope::Cancel(c)) if (c.route, c.call) == (r.route, r.call)))
            && !self.frames.iter().any(|f| f.read && matches!(&f.envelope, Some(Envelope::Result(a)) if (a.route, a.call) == (r.route, r.call))) {
            eprintln!("replay-peer relaxed: crossed {}", described(envelope));
            return Ok(Vec::new());
        }
        Err(self.differs(&described(envelope)))
    }

    /// A request of the app's the recording lacks anywhere (UI timing: a run sends it or not; spec "Replays": "same as we had in
    /// old helper/app", whose rule this is): the recording's answer when that is unambiguous (every recorded equal
    /// request answered alike, or its command only ever acknowledged), else the helper's answer for what it cannot serve
    /// now. While an equal recorded request is still unanswered where the replay is, the helper is still answering that
    /// one: this one gets nothing. Listed on standard error, as the old replay listed what it relaxed.
    fn unrecorded(&mut self, call: &EnvelopeCall) -> Option<Vec<Envelope>> {
        if system(call) { return None }
        // One naming an object the recording never paired (an extra open) is told apart by its command alone.
        let sent = self.rename(call, None).map(|(sent, _)| sent);
        let recorded = |&(route, number): &(u64, u64)| match self.requests.get(&(route, number)).map(|&i| &self.frames[i].envelope) {
            Some(Some(Envelope::Call(c))) => Some(c),
            _ => None,
        };
        let outcome = |key: &(u64, u64)| match self.results.get(key).map(|&i| &self.frames[i].envelope) {
            Some(Some(Envelope::Result(r))) => Some(r.outcome.clone()),
            _ => None,
        };
        let alike: Vec<&(u64, u64)> = self.commands.iter().filter(|(key, command)| key.0 == call.route && **command == (call.part, call.command)).map(|(key, _)| key).collect();
        let same: Vec<&(u64, u64)> = alike.iter().copied().filter(|key| recorded(key).is_some_and(|c| sent.as_ref().is_some_and(|s| c.params == s.params))).collect();
        let label = described(&Envelope::Call(call.clone()));
        if same.iter().any(|key| self.calls.contains_key(key) && self.results.get(key).is_none_or(|&i| !self.frames[i].done)) {
            eprintln!("replay-peer relaxed: unanswered {label}");
            return Some(Vec::new());
        }
        let (same, any): (Vec<Outcome>, Vec<Outcome>) = (same.into_iter().filter_map(outcome).collect(), alike.into_iter().filter_map(outcome).collect());
        let empty = Outcome::Ok(Vec::new());
        // A close is always acknowledged: every part ends an object it has, or has none to end, without an error.
        let known = same.first().filter(|first| same.iter().all(|o| o == *first)).cloned()
            .or_else(|| ((!any.is_empty() && any.iter().all(|o| *o == empty)) || closes(call)
                || ssh_close(call).is_some_and(|route| self.ended_routes.contains(&route))).then_some(empty));
        eprintln!("replay-peer relaxed: {} {label}", if known.is_some() { "answered" } else { "unrecorded" });
        self.extra.insert((call.route, call.call));
        let outcome = known.unwrap_or_else(|| Outcome::Error("unavailable: Not in the recording: the helper did not answer this request.".into()));
        Some(vec![Envelope::Result(EnvelopeResult { route: call.route, call: call.call, outcome })])
    }

    /// Whether `call` names an object the app paired with a recorded twin (an open nothing else tells apart).
    fn twinned(&self, call: &EnvelopeCall) -> bool {
        let mut lives = Vec::new();
        !self.twins.is_empty() && Command::objects(call.part, call.command, &call.params, &mut |id| lives.push(id)).is_some()
            && lives.iter().any(|live| self.aliases.get(live).is_some_and(|recorded| self.twins.contains(recorded)))
    }

    /// Whether the segment still has a recorded call of `call`'s command on its route (one a swap could pair it with).
    fn alike(&self, call: &EnvelopeCall) -> bool {
        self.segment().into_iter().any(|i| matches!(&self.frames[i].envelope, Some(Envelope::Call(c)) if (c.route, c.part, c.command) == (call.route, call.part, call.command)))
    }

    /// The pairs `call` needs to be one of the segment's recorded calls, swapped in for two conflicting pairs when what
    /// was taken and sent reads the same with them: true when swapped.
    /// `twins`: only with recorded calls whose objects are all twins (the pairing a frame further on must not settle).
    fn swap(&mut self, call: &EnvelopeCall, twins: bool) -> bool {
        for index in self.segment() {
            let Some(Envelope::Call(recorded)) = &self.frames[index].envelope else { continue };
            if (recorded.route, recorded.part, recorded.command) != (call.route, call.part, call.command)||!self.owned(recorded,call) { continue }
            let (mut ids, mut lives) = (Vec::new(), Vec::new());
            if Command::objects(recorded.part, recorded.command, &recorded.params, &mut |id| ids.push(id)).is_none()
                || Command::objects(call.part, call.command, &call.params, &mut |id| lives.push(id)).is_none() || ids.len() != lives.len()
                || twins && !ids.iter().all(|id| self.twins.contains(id)) { continue }
            let (mut objects, mut aliases) = (self.objects.clone(), self.aliases.clone());
            let mut affected: BTreeSet<u32> = lives.iter().copied().collect();
            for (&original, &live) in ids.iter().zip(&lives) {
                let (other, was) = (aliases.get(&live).copied(), objects.get(&original).copied());
                objects.insert(original, live);
                aliases.insert(live, original);
                if let (Some(other), Some(was)) = (other, was) && other != original { objects.insert(other, was); aliases.insert(was, other); affected.insert(was); }
            }
            if (objects.clone(), aliases.clone()) == (self.objects.clone(), self.aliases.clone()) { continue }
            let saved = (std::mem::replace(&mut self.objects, objects), std::mem::replace(&mut self.aliases, aliases));
            if self.unchanged(&affected) { return true }
            (self.objects, self.aliases) = saved;
        }
        false
    }

    /// Under the pairs now: every call taken is still one of the recorded calls taken (each of them once), and each
    /// object (each set of objects one frame names) got the same frames sent, in the same order.
    /// Only the frames naming the app's objects the swap moved (`affected`) can read differently: the rest stay as checked.
    fn unchanged(&mut self, affected: &BTreeSet<u32>) -> bool {
        let names = |envelope: &Envelope| { let mut hit = false; if let Envelope::Call(c) = envelope { Command::objects(c.part, c.command, &c.params, &mut |id| hit |= affected.contains(&id)); } hit };
        let moved: Vec<usize> = (0..self.taken.len()).filter(|&k| names(&Envelope::Call(self.taken[k].1.clone()))).collect();
        let mut free: Vec<usize> = moved.iter().map(|&k| self.taken[k].0).collect();
        let mut assigned = Vec::new();
        for call in moved.iter().map(|&k| &self.taken[k].1) {
            let Some(at) = free.iter().position(|&i| match (&self.frames[i].envelope, self.rename(call, None)) {
                (Some(Envelope::Call(recorded)), Some((sent, _))) => self.owned(recorded,call)&&self.frames[i].expected.matches(&frame(true, &Envelope::Call(EnvelopeCall { call: recorded.call, ..sent }))),
                _ => false,
            }) else { return false };
            assigned.push(free.remove(at));
        }
        let (mut before, mut after) = (BTreeMap::<Vec<u32>, Vec<Envelope>>::new(), BTreeMap::<Vec<u32>, Vec<Envelope>>::new());
        let recorded: BTreeMap<u64, (u64, u64)> = self.calls.iter().map(|(&key, &live)| (live, key)).collect();
        for (i, out) in &self.sent {
            let named = self.named_by(out, &recorded);
            if !named.iter().any(|id| affected.contains(id)) { continue }
            let Some(now) = self.frames[*i].envelope.clone().and_then(|e| self.renumber(e)) else { return false };
            before.entry(named).or_default().push(out.clone());
            after.entry(self.named_by(&now, &recorded)).or_default().push(now);
        }
        if before != after { return false }
        for (k, now) in moved.into_iter().zip(assigned) { self.taken[k].0 = now }
        true
    }

    /// The objects a frame the helper sent names, sorted.
    fn named(&self, envelope: &Envelope) -> Vec<u32> {
        let recorded: BTreeMap<u64, (u64, u64)> = match envelope {
            Envelope::Result(r) => self.calls.iter().find(|(_, live)| **live == r.call).map(|(&key, &live)| (live, key)).into_iter().collect(),
            _ => BTreeMap::new(),
        };
        self.named_by(envelope, &recorded)
    }

    /// `named` with the recorded call of each live one at hand (`recorded`: live number -> route and recorded number).
    fn named_by(&self, envelope: &Envelope, recorded: &BTreeMap<u64, (u64, u64)>) -> Vec<u32> {
        let mut ids = Vec::new();
        let _ = match envelope {
            Envelope::Notify(n) => Notify::objects(n.part, n.notify, &n.data, &mut |id| ids.push(id)),
            Envelope::Call(c) => Command::objects(c.part, c.command, &c.params, &mut |id| ids.push(id)),
            Envelope::Result(EnvelopeResult { route, call, outcome: Outcome::Ok(bytes) }) => recorded.get(call)
                .and_then(|&(r, recorded)| (r == *route).then_some(recorded))
                .and_then(|recorded| self.commands.get(&(*route, recorded)).copied())
                .and_then(|(part, command)| Command::result_objects(part, command, bytes, &mut |id| ids.push(id))),
            _ => None,
        };
        ids.sort();
        ids
    }

    fn match_(&mut self, envelope: &Envelope) -> io::Result<Option<Option<Envelope>>> {
        let Some((index, early)) = self.candidate(envelope) else { return Ok(None) };
        let recorded = self.frames[index].envelope.clone().expect("a candidate is a frame");
        if let (Envelope::Call(recorded), Envelope::Call(call)) = (&recorded, envelope) {
            let (sent, pairs) = self.rename(call, Some(recorded)).expect("the candidate renamed it");
            self.learn(pairs);
            self.taken.push((index, call.clone()));
            self.beyond = self.beyond.max(index);
            if self.observed&&!self.results.contains_key(&(recorded.route,recorded.call)){
                if !self.frames[index].expected.matches(&frame(true,&Envelope::Call(sent.clone()))){return Err(self.differs(&described(envelope)))}
                if let Some(run)=key(&sent){self.settle(&run)?;}
                self.calls.insert((recorded.route,recorded.call),call.call);self.frames[index].done=true;
                return Ok(Some(None))
            }
            if let Some(run) = key(&sent) {
                // Recorded calls with its key before its run's segment are no state any more.
                let within = self.around(index);
                let start = within.first().copied().unwrap_or(index);
                let older: Vec<usize> = self.keys.get(&run).map_or(Vec::new(), |keyed| keyed.iter().copied().filter(|&i| i < start && !self.frames[i].done).collect());
                for older in older { self.pass(older) }
                return self.begin(within, index, run, call, sent).map(Some);
            }
            self.calls.insert((recorded.route, recorded.call), call.call);
            let opening = (index > self.first() || read_only(recorded)) && self.opening(index).is_some();
            if opening { self.openings.insert(index); }
            if early {
                self.frames[index].done = true;
                return if opening { Ok(Some(None)) } else { self.answer(recorded.route, recorded.call).map(Some) };
            }
        }
        self.frames[index].done = true;
        Ok(Some(None))
    }

    /// The recorded frame that takes the app's `envelope`, and whether it is ahead of the segment. A state report: its
    /// key's recorded calls with its value, the oldest first; then the newest one the recording passed (the last one
    /// wins); then the ones ahead. Any other: the segment, then the rest of the link. Only frames of its own shape can take
    /// it (another command's never renames to it), tried lazily after the segment.
    fn candidate(&self, envelope: &Envelope) -> Option<(usize, bool)> {
        let (segment, reach) = (self.segment(), self.reach());
        let takes = |index: usize| -> bool {
            let Some(recorded) = &self.frames[index].envelope else { return false };
            match (recorded, envelope) {
                (Envelope::Call(recorded), Envelope::Call(call)) => {
                    if !self.owned(recorded,call) { return false }
                    let Some((sent, _)) = self.rename(call, Some(recorded)) else { return false };
                    if self.calls.contains_key(&(recorded.route, recorded.call)) { return false }
                    // A keyed call's own value is free until its run ends; strict ones match whole.
                    match key(&sent) {
                        Some(run) => key(recorded).as_ref() == Some(&run),
                        None => self.frames[index].expected.matches(&frame(true, &Envelope::Call(sent))),
                    }
                }
                (Envelope::Cancel(recorded), Envelope::Cancel(cancel)) => cancel.route == recorded.route
                    && (self.calls.get(&(recorded.route, recorded.call)) == Some(&cancel.call)
                        || self.members.iter().any(|(r, numbers, lives)| *r == cancel.route && numbers.contains(&recorded.call) && lives.contains(&cancel.call))),
                (recorded, actual) => std::mem::discriminant(recorded) == std::mem::discriminant(actual)
                    && self.frames[index].expected.matches(&frame(true, actual)),
            }
        };
        if let Some(&index) = segment.iter().find(|&&i| takes(i)) { return Some((index, false)) }
        let mine: &[usize] = self.shapes.get(&shape(envelope)).map_or(&[], |v| v.as_slice());
        let pending = |i: &usize| !self.frames[*i].done && !segment.contains(i);
        let same = || mine.iter().copied().filter(|i| pending(i) && self.optional(*i) && match (&self.frames[*i].envelope, envelope) {
            (Some(Envelope::Call(recorded)), Envelope::Call(call)) => self.rename(call, Some(recorded)).is_some_and(|(sent, _)| self.frames[*i].expected.matches(&frame(true, &Envelope::Call(sent)))),
            _ => false,
        });
        let ahead = mine.partition_point(|&i| i < reach);
        let passed = || mine[..ahead].iter().rev().copied().filter(|i| pending(i) && self.optional(*i));
        let later = || mine[ahead..].iter().copied().filter(pending);
        same().chain(passed()).chain(later()).find(|&i| takes(i)).map(|i| (i, true))
    }

    /// Recorded frame `index` is a call with key `run`.
    fn keyed(&self, index: usize, run: &Key) -> bool {
        matches!(&self.frames[index].envelope, Some(Envelope::Call(c)) if key(c).as_ref() == Some(run))
    }

    /// A run starts (its key's run before it ends): the segment's recorded calls with its key are the run's, taken now
    /// (the helper's frames after them go out as they would have), their recorded results replaced by its last one's,
    /// which each of the app's calls gets.
    fn begin(&mut self, within: Vec<usize>, index: usize, run: Key, call: &EnvelopeCall, sent: EnvelopeCall) -> io::Result<Option<Envelope>> {
        self.settle(&run)?;
        let mut frames: Vec<usize> = within.into_iter().filter(|&i| self.keyed(i, &run)).collect();
        // A cancelled request owns its pending task separately from completed siblings of the same key.
        if frames.iter().any(|&i| matches!(&self.frames[i].envelope,Some(Envelope::Call(c)) if self.cancelled.contains(&(c.route,c.call)))) { frames.retain(|&i|i==index); }
        let numbers: BTreeSet<u64> = frames.iter().filter_map(|&i| match &self.frames[i].envelope { Some(Envelope::Call(c)) => Some(c.call), _ => None }).collect();
        let last = *frames.last().expect("a run has its first call");
        let Some(Envelope::Call(recorded)) = self.frames[last].envelope.clone() else { unreachable!("a run is calls") };
        let pending = self.cancelled.contains(&(recorded.route,recorded.call));
        // A state report's run is answered at once (its answer is the last one's, whenever the UI reports); so is a
        // change answered right after it. A change whose answer the recording has after other frames (what the app did
        // meanwhile, the helper's states) gets it there.
        let deferred = !pending && !Command::report(recorded.part, recorded.command)
            && self.results.get(&(recorded.route, recorded.call)).is_some_and(|&at| !self.frames[at].done
                && (last + 1..at).any(|i| !self.frames[i].done && !frames.contains(&i)));
        if deferred { self.deferred.insert((recorded.route, recorded.call)); }
        let mut outcome = None;
        for number in &numbers {
            let Some(&at) = self.results.get(&(run.0, *number)) else { continue };
            if self.frames[at].done { continue }
            if *number == recorded.call && (pending || deferred) { continue }
            if let Some(Envelope::Result(r)) = &self.frames[at].envelope && r.call == recorded.call { outcome = Some(r.outcome.clone()) }
            self.frames[at].done = true;
        }
        for index in frames { self.frames[index].done = true }
        if pending || deferred { self.calls.insert((recorded.route,recorded.call),call.call); }
        self.members.push((call.route, numbers, BTreeSet::from([call.call])));
        self.runs.insert(run, Run { last, number: recorded.call, sent: EnvelopeCall { call: call.call, ..sent }, outcome: outcome.clone() });
        Ok(outcome.map(|outcome| Envelope::Result(EnvelopeResult { route: call.route, call: call.call, outcome })))
    }

    /// Key `run`'s run has the app's call with its recorded last value last.
    fn reached(&self, run: &Key) -> bool {
        let Some(open) = self.runs.get(run) else { return false };
        let Some(Envelope::Call(recorded)) = &self.frames[open.last].envelope else { return false };
        self.frames[open.last].expected.matches(&frame(true, &Envelope::Call(EnvelopeCall { call: recorded.call, ..open.sent.clone() })))
    }

    /// Key `run`'s run ended (a newer one starts, or the app closed): its last value must be the recorded last one.
    fn settle(&mut self, run: &Key) -> io::Result<()> {
        let Some(run) = self.runs.remove(run) else { return Ok(()) };
        let frame_ = &self.frames[run.last];
        let Some(Envelope::Call(recorded)) = &frame_.envelope else { unreachable!("a run is calls") };
        let value = EnvelopeCall { call: recorded.call, ..run.sent.clone() };
        // A state report ends on whatever the app's UI reported last (spec "Small things": show, resize, focus are state,
        // the last one wins): when it reports it is the app's timing, which a replay does not reproduce.
        if !Command::report(recorded.part, recorded.command) && !frame_.expected.matches(&frame(true, &Envelope::Call(value.clone()))) {
            return Err(invalid(format!("record {}: a keyed run of {} ends on another value than recorded: recorded {}, sent {}", frame_.expected.record,
                captures::name((recorded.part, recorded.command)), described(&Envelope::Call(recorded.clone())), described(&Envelope::Call(value)))));
        }
        self.calls.insert((recorded.route, recorded.call), run.sent.call);
        Ok(())
    }

    /// `call` with the recorded objects and journal tickets (paired with `recorded`'s in order, consistent with the pairs
    /// known; without `recorded`, the known pairs only) and numbered as `recorded`; the new pairs.
    fn rename(&self, call: &EnvelopeCall, recorded: Option<&EnvelopeCall>) -> Option<(EnvelopeCall, Pairs)> {
        let (mut ids, mut numbers) = (Vec::new(), Vec::new());
        if let Some(recorded) = recorded {
            if (recorded.route, recorded.part, recorded.command) != (call.route, call.part, call.command) { return None }
            Command::objects(recorded.part, recorded.command, &recorded.params, &mut |id| ids.push(id))?;
            Command::tickets_mut(recorded.part, recorded.command, &recorded.params, &mut |t| { numbers.push(t); t })?;
        }
        let (mut pairs, mut valid, mut at) = (Vec::new(), true, 0);
        let params = Command::objects_mut(call.part, call.command, &call.params, &mut |live| {
            let original = if recorded.is_some() { at += 1; ids.get(at - 1).copied() } else { self.aliases.get(&live).copied() };
            let Some(original) = original else { valid = false; return live };
            if self.objects.get(&original).is_some_and(|&l| l != live) || self.aliases.get(&live).is_some_and(|&o| o != original) { valid = false }
            pairs.push((original, live));
            original
        })?;
        if !valid || at != ids.len() { return None }
        let (mut tickets, mut at) = (Vec::new(), 0);
        let params = Command::tickets_mut(call.part, call.command, &params, &mut |live| {
            let original = if recorded.is_some() { at += 1; numbers.get(at - 1).copied() } else { self.ticket_aliases.get(&live).copied() };
            let Some(original) = original else { valid = false; return live };
            if self.tickets.get(&original).is_some_and(|&l| l != live) || self.ticket_aliases.get(&live).is_some_and(|&o| o != original) { valid = false }
            tickets.push((original, live));
            original
        })?;
        if !valid || at != numbers.len() { return None }
        // A request's size is never compared (spec "Replays": geometry follows drawing): a pane opens at the grid its
        // view shows, which the app's layout gives as it draws; the recorded open's grid stands for it.
        let params = match recorded {
            Some(recorded) if (call.part, call.command) == (commands::PtyOpen::PART, commands::PtyOpen::ID) => {
                let (mut live, was) = (messages::api::PtyOpenParams::decode(&params)?, messages::api::PtyOpenParams::decode(&recorded.params)?);
                live.grid = was.grid;
                live.encoded()
            }
            _ => params,
        };
        Some((EnvelopeCall { call: recorded.map_or(call.call, |r| r.call), params, ..call.clone() }, (pairs, tickets)))
    }

    /// The app's frame on one of the link's lifetimes (`streamed`): its open takes the oldest recorded one of its kind and
    /// input still to come; an output, the lifetime's next recorded output (the world's rows go on meanwhile); an echo, the
    /// row given last. Each is answered at once; the lifetimes' next rows go with the helper's frames (`emit`).
    /// What the app sends on a lifetime whose recording ended is dropped. None: no frame of a lifetime of this link.
    fn stream(&mut self, call: &EnvelopeCall) -> io::Result<Option<Vec<Envelope>>> {
        if !row_kind(call) || call.command == commands::SystemCarry::ID || call.command == commands::SystemAdvance::ID { return Ok(None) }
        let reply = Envelope::Result(EnvelopeResult { route: call.route, call: call.call, outcome: Outcome::Ok(Vec::new()) });
        if let Some(p) = open(call) {
            if observes(&p) { return Ok(None) }
            let taken = self.stream_of.keys().copied().find(|&i| self.frames[i].read && !self.frames[i].done
                && matches!(&self.frames[i].envelope, Some(Envelope::Call(c)) if open(c).is_some_and(|o| (&o.kind, &o.input) == (&p.kind, &p.input))));
            let Some(at) = taken else { return Ok(None) };
            let t = self.stream_of[&at];
            self.learn((Vec::new(), vec![(t, p.ticket)]));
            self.done(at);
        } else {
            let Some(live) = ticket(call) else { return Ok(None) };
            let Some(&recorded) = self.ticket_aliases.get(&live).filter(|t| self.streamed.contains_key(t)) else { return Ok(None) };
            let start = self.unfinished(recorded);
            let frames = &self.streamed[&recorded];
            let echo = row(call);
            let at = frames[start..].iter().copied().find(|&i| !self.frames[i].done && if echo { self.given.contains(&i) }
                else { matches!(&self.frames[i].envelope, Some(Envelope::Call(c)) if c.command == commands::SystemOutput::ID) });
            let Some(at) = at else {
                if !echo && self.ended(live) { return Ok(Some(vec![reply])) }
                return Err(self.differs(&described(&Envelope::Call(call.clone()))));
            };
            let Some(Envelope::Call(c)) = &self.frames[at].envelope else { unreachable!("a lifetime's frame is a call") };
            let same = c.command == call.command && Command::tickets_mut(c.part, c.command, &c.params, &mut |_| live).is_some_and(|params| params == call.params);
            if !same {
                let f = &self.frames[at];
                return Err(invalid(format!("record {} ({} ns): expected {}, got {}", f.expected.record, f.expected.entry.clock,
                    described(f.envelope.as_ref().expect("a lifetime's frame")), described(&Envelope::Call(call.clone())))));
            }
            self.done(at);
        }
        Ok(Some(std::iter::once(reply).chain(self.emit()?).collect()))
    }

    /// Recorded frame `index` taken, with the helper's recorded result to it.
    fn done(&mut self, index: usize) {
        self.frames[index].done = true;
        self.beyond = self.beyond.max(index);
        if let Some(Envelope::Call(c)) = &self.frames[index].envelope && let Some(&result) = self.results.get(&(c.route, c.call)) { self.frames[result].done = true }
    }

    /// Each lifetime's next row the app has (its ticket paired), given once nothing of its own is before it: not a row
    /// given and not echoed yet, nor an output or open the app has not sent (a renderer's hand-back also waits for the
    /// app's typing, `give_row`); nor an act of the app's recorded before it (upstream AppReplay gives an `in.` row once
    /// the acts owed before it were consumed: a file the app wrote is what its mailbox then read).
    ///
    /// A lifetime's rows go up to `AHEAD` past the last one the app echoed: its ticket takes them in order, one at a time
    /// (AppReplay.Ticket), so a flood of output (a program printing 200000 lines) is not one round trip per row.
    fn flows(&mut self) -> Vec<Envelope> {
        const AHEAD: usize = 256;
        let mut out = Vec::new();
        let act = self.unacted();
        let lifetimes: Vec<u64> = self.streamed.keys().copied().filter(|t| self.tickets.contains_key(t)).collect();
        for recorded in lifetimes {
            let (start, len) = (self.unfinished(recorded), self.streamed[&recorded].len());
            let mut ahead = 0;
            for k in start..len {
                let next = self.streamed[&recorded][k];
                if self.frames[next].done { continue }
                if ahead >= AHEAD || next > act { break }
                if !self.ungiven(next) {
                    // A row given, its echo still to come: the next may follow it, unless a test's check waits on it (each
                    // check sees the state its recorded one saw). An output or open of the app's: wait.
                    if self.given.contains(&next) && !self.windowed(next) { ahead += 1; continue }
                    break;
                }
                // A row a test's check waits on goes only when it is the lifetime's next to take, as the check saw it.
                if ahead > 0 && self.windowed(next) { break }
                let Some(row) = self.give_row(next) else { break };
                out.push(row);
                ahead += 1;
                if self.windowed(next) { break }
            }
        }
        out
    }

    /// Where in `mains` the frames from `index` on start.
    fn after(&self, index: usize) -> usize { self.mains.partition_point(|&i| i < index) }

    /// Where lifetime `recorded`'s first frame not done yet is in its `streamed` frames (each frame is done once).
    fn unfinished(&mut self, recorded: u64) -> usize {
        let frames = &self.streamed[&recorded];
        let mut at = self.unfinished.get(&recorded).copied().unwrap_or(0);
        while at < frames.len() && self.frames[frames[at]].done { at += 1 }
        self.unfinished.insert(recorded, at);
        at
    }

    /// Recorded frame `index` is among the rows a test's check still to pass waits on (its window).
    fn windowed(&self, index: usize) -> bool {
        self.windows.iter().any(|(step, rows)| !self.frames[*step].done && rows.contains(&index))
    }

    /// The first act of the app's (a System operation on its world: not an observation, a value or a note) it has not
    /// done yet; none: past the link's end.
    fn unacted(&mut self) -> usize {
        let act = |f: &Frame| f.read && !f.done && !f.adopted
            && matches!(&f.envelope, Some(Envelope::Call(c)) if io(c).is_some_and(|p| !observation(&p) && !p.kind.starts_with("replay.")));
        while self.acted < self.frames.len() && !act(&self.frames[self.acted]) { self.acted += 1 }
        self.acted
    }

    fn learn(&mut self, (objects, tickets): Pairs) {
        for (original, live) in objects { self.objects.insert(original, live); self.aliases.insert(live, original); }
        for (original, live) in tickets { self.tickets.insert(original, live); self.ticket_aliases.insert(live, original); }
    }

    /// A journal call of the app's no recorded frame is for: system.rows, system.advance and system.carry (a replay's own
    /// questions and signals), an observation ask and its echo, and the frames of work the recording never saw begin. None:
    /// taken as any frame.
    fn journal(&mut self, call: &EnvelopeCall) -> io::Result<Option<Vec<Envelope>>> {
        let reply = |outcome| Envelope::Result(EnvelopeResult { route: call.route, call: call.call, outcome });
        match call.command {
            commands::SystemRows::ID => {
                let (rows, clocks) = self.rows.iter().filter(|(row, _)| matches!(row, SystemRow::Seed(_) | SystemRow::Made(_))).cloned().unzip();
                return Ok(Some(vec![reply(Outcome::Ok(SystemRows { rows, clocks }.encoded()))]));
            }
            // The app's own I/O: its stream's next recorded answer (spec: N independent streams; nothing else waits on it).
            commands::SystemCall::ID => {
                let p = SystemCallParams::decode(&call.params).ok_or_else(|| invalid("system.call that does not read".into()))?;
                if p.kind == "replay.asked" {
                    self.asked_before(&p);
                    return Ok(Some(std::iter::once(reply(Outcome::Ok(SystemCall::default().encoded()))).chain(self.emit()?).collect()));
                }
                let key = stream(&p);
                let at = match p.at {
                    None if p.kind.starts_with("replay.") => { let n = self.noted.entry(p.kind.clone()).or_default(); *n += 1; *n - 1 }
                    at => at.and_then(|at| usize::try_from(at).ok()).ok_or_else(|| invalid(format!("system.call {} names no place in its stream", p.kind)))?,
                };
                let at = if observes_io(&p) { self.anchored(&key, at) } else { at };
                let answer = self.streams.get(&key).and_then(|calls| calls.get(at).or(calls.last())).cloned();
                if p.kind.starts_with("replay.") { self.noting.insert((call.route, call.call)); }
                // An application's end: every recorded end whose frame the app had received by now is acknowledged (a
                // run that applied notifies together ends once for all of them).
                if p.kind == "replay.application.end" {
                    let live = receipt(&p).unwrap_or(0);
                    for &(end, frame) in &self.ends {
                        if frame.is_none_or(|frame| self.landed.get(&frame).is_some_and(|&at| at <= live)) { self.frames[end].done = true }
                    }
                }
                // Its recorded frame, when on this link, is done: the close then knows it was asked.
                else if let Some((_, Some(frame))) = answer { self.frames[frame].done = true }
                // One the recording never did: neither output nor failure (the app names it `unrecorded`).
                let Some((SystemCallParams { result, error, .. }, _)) = answer else {
                    return Ok(Some(std::iter::once(reply(Outcome::Ok(SystemCall::default().encoded()))).chain(self.emit()?).collect()));
                };
                return Ok(Some(std::iter::once(reply(Outcome::Ok(SystemCall { result, error, ..Default::default() }.encoded()))).chain(self.emit()?).collect()));
            }
            commands::SystemValues::ID => {
                let kinds = self.values.iter().map(|p| p.kind.clone()).collect();
                let inputs = self.values.iter().map(|p| stream(p).1).collect();
                let outputs = self.values.iter().map(|p| p.result.as_ref().map(|v| v.encoded()).unwrap_or_default()).collect();
                return Ok(Some(vec![reply(Outcome::Ok(SystemValues { kinds, inputs, outputs }.encoded()))]));
            }
            commands::SystemAdvance::ID | commands::SystemCarry::ID => {
                match Command::read(call.part, call.command, &call.params) {
                    Some(Command::System(command::System::Carry(p))) => self.carry(p),
                    Some(Command::System(command::System::Advance(_))) => self.advance(),
                    _ => return Err(invalid(format!("{} that does not read", captures::name((call.part, call.command))))),
                }
                return Ok(Some(std::iter::once(reply(Outcome::Ok(Vec::new()))).chain(self.emit()?).collect()));
            }
            _ => {}
        }
        // What the app draws for its renderer child and types to it: its own loop, never compared (its typing is what the
        // child's hand-backs wait for).
        if let Some(Command::System(command::System::Output(p))) = Command::read(call.part, call.command, &call.params)
            && let Some(&recorded) = self.ticket_aliases.get(&p.ticket) && self.renderers.contains(&recorded) && ["out.input", "out.slave.wire"].contains(&p.kind.as_str()) {
            if p.kind == "out.input" { self.typed.entry(recorded).or_default().extend(unfocused(raw(&p.value))) }
            return Ok(Some(std::iter::once(reply(Outcome::Ok(Vec::new()))).chain(self.emit()?).collect()));
        }
        if let Some(out) = self.stream(call)? { return Ok(Some(out)) }
        let live = ticket(call);
        if live.is_some_and(|t| self.unseen.contains(&t)) || (row(call) && live.is_some_and(|t| self.asked.remove(&t))) {
            return Ok(Some(vec![reply(Outcome::Ok(Vec::new()))]));
        }
        match open(call) { Some(p) if observes(&p) => Ok(Some(self.observe(call, p))), _ => Ok(None) }
    }

    /// The app's note at this helper's start (`replay.asked`): how many of each I/O stream it asked of the helpers before.
    /// What the recording has of those on this link the app already did (it asked the helper then current; the recording's
    /// had ended by then).
    fn asked_before(&mut self, p: &SystemCallParams) {
        let Some(value) = p.value.as_ref().and_then(|v| messages::value::read(&v.encoded()).ok()) else { return };
        let Some(items) = messages::value::view(&value).array() else { return };
        let asked: Vec<((String, Vec<u8>), usize)> = items.filter_map(|item| Some(((item.get("kind")?.string()?.to_string(), item.get("input")?.bytes()?.to_vec()),
            usize::try_from(item.get("count")?.unsigned()?).ok()?))).collect();
        for (key, count) in asked {
            let frames: Vec<usize> = self.streams.get(&key).map_or(Vec::new(), |calls| calls.iter().take(count).filter_map(|(_, frame)| *frame).collect());
            for frame in frames { self.done(frame) }
        }
    }

    /// Which of an observation stream's recorded answers the app's `at`-th ask gets: one recorded between the test's last
    /// step the replay passed and its next one (upstream AppReplay: the test's reads see the state as of its next step).
    /// A test's poll loop asks as often as its condition needs, more or fewer times than the recording did; by its count
    /// alone a read after the loop would see what the recording saw inside it (a server's state from before what the app
    /// already has), and a loop asking more would read what the recording saw after its step. In between it counts as
    /// asked (a replay in the recorded order gets the recorded answers); both bounds only move on, so answers do too.
    fn anchored(&mut self, key: &(String, Vec<u8>), at: usize) -> usize {
        let step = |f: &Frame| f.read && matches!(&f.envelope, Some(Envelope::Call(c)) if system(c) && c.command == commands::SystemStep::ID);
        let passed = self.frames.iter().rposition(|f| step(f) && f.done);
        let next = (passed.map_or(0, |p| p + 1)..self.frames.len()).find(|&i| step(&self.frames[i]) && !self.frames[i].done);
        let recorded = self.streams.get(key).map_or(&[][..], |v| v.as_slice());
        let floor = passed.and_then(|passed| recorded.iter().rposition(|(_, frame)| frame.is_some_and(|f| f < passed))).map_or(0, |n| n + 1);
        let cap = next.and_then(|next| recorded.iter().rposition(|(_, frame)| frame.is_some_and(|f| f < next))).filter(|&cap| cap >= floor);
        let drift = self.drift.entry(key.clone()).or_default();
        let counted = at.saturating_add_signed(*drift);
        let pick = cap.map_or(counted, |cap| counted.min(cap)).max(floor);
        *drift = pick as isize - at as isize;
        pick
    }

    /// A lifetime the app carried to this helper (system.carry): the one the recording had open where this link starts,
    /// of its kind and input (the oldest first), is the app's ticket's; none: work the recording never saw (its frames
    /// are dropped, nothing comes for it).
    fn carry(&mut self, p: SystemOpenParams) {
        match self.lives.iter().position(|l| (&l.kind, &l.input) == (&p.kind, &p.input)) {
            Some(at) => { let recorded = self.lives.remove(at).ticket; self.learn((Vec::new(), vec![(recorded, p.ticket)])) }
            None => { self.unseen.insert(p.ticket); }
        }
    }

    /// An observation the app asks (as often as it polls): answered at once with the answer to the newest recorded ask of
    /// its kind and input before where the replay is in the case's journal: for a test's check (`poll`) its next step (past
    /// its step's hold: that step's open), for the app what it does next (`ahead`); never an older one than that asker got
    /// last. A value the app made (an identity) is handed back in recorded order. None recorded (or none left): an
    /// `unrecorded` row (the ask fails as one the recording never saw; the app makes a value again).
    fn observe(&mut self, call: &EnvelopeCall, p: SystemOpenParams) -> Vec<Envelope> {
        let reply = Envelope::Result(EnvelopeResult { route: call.route, call: call.call, outcome: Outcome::Ok(Vec::new()) });
        let (key, floor) = ((p.kind.clone(), p.input.clone()), (p.kind.clone(), p.input.clone(), p.poll));
        let recorded: &[usize] = self.asks.get(&key).map_or(&[], |v| v.as_slice());
        let last = self.last.get(&floor).copied();
        let pick = if p.kind.starts_with("open.identity.") {
            recorded.get(last.map_or(0, |l| recorded.partition_point(|&n| n <= l))).copied()
        } else {
            let bound = self.before[if p.poll { self.holding().unwrap_or_else(|| self.ahead(true)) } else { self.ahead(false) }];
            recorded[..recorded.partition_point(|&n| n < bound)].last().or(recorded.first()).map(|&n| last.map_or(n, |l| n.max(l)))
        };
        let Some((pick, answer)) = pick.and_then(|n| Some((n, event(&self.rows[*self.replies.get(&n)?].0)?))) else { return vec![reply, unrecorded(p.ticket)] };
        self.last.insert(floor, pick);
        self.asked.insert(p.ticket);
        vec![reply, note(SystemEventParams { ticket: p.ticket, ..answer })]
    }

    /// An app frame no recorded one takes: an open of work the recording never saw begin (a timer loop going on past it)
    /// gets an `unrecorded` row and its ticket's later frames are dropped, unless a recorded open of its kind is still to
    /// come (then it differs: a divergence); what the app sends on a lifetime the recording ended is dropped.
    fn untaken(&mut self, call: &EnvelopeCall) -> Option<Vec<Envelope>> {
        let reply = Envelope::Result(EnvelopeResult { route: call.route, call: call.call, outcome: Outcome::Ok(Vec::new()) });
        if let Some(p) = open(call) {
            if self.kinds.get(&p.kind).is_some_and(|opens| opens.iter().any(|&i| !self.frames[i].done)) { return None }
            self.unseen.insert(p.ticket);
            return Some(vec![reply, unrecorded(p.ticket)]);
        }
        (system(call) && call.command == commands::SystemOutput::ID && ticket(call).is_some_and(|t| self.ended(t))).then(|| vec![reply])
    }

    /// The recorded lifetime of the app's ticket `live` ended (its result, error, exit or end was given).
    fn ended(&self, live: u64) -> bool {
        let Some(&recorded) = self.ticket_aliases.get(&live) else { return false };
        self.given.iter().map(|&i| &self.rows[self.before[i]].0).any(|row| ticketed(row) == Some(recorded) && ends(row))
    }

    /// A state report the app has not sent holds the helper's next frames.
    fn reporting(&self) -> bool {
        self.segment().into_iter().any(|i| self.report(i)) || !self.unopened_before_step().is_empty() || !self.uncancelled().is_empty()
    }

    /// Same-turn cancels (`turns`) whose call the app sent and whose cancel it has not: they hold the call's answer.
    fn uncancelled(&self) -> Vec<usize> {
        self.turns.iter().filter(|&(&cancel, &call)| self.frames[call].done && !self.frames[cancel].done).map(|(&cancel, _)| cancel).collect()
    }

    /// The subscriptions and closes the app has not sent that the held step waits for (nothing else of the app's is owed
    /// before it): views appearing or going away on the UI's timing.
    fn unopened_before_step(&self) -> Vec<usize> {
        if self.held.is_empty() { return Vec::new() }
        let Some(at) = self.frames.iter().position(|f| f.read && !f.done && matches!(&f.envelope, Some(Envelope::Call(c)) if system(c) && c.command == commands::SystemStep::ID)) else { return Vec::new() };
        let owed: Vec<usize> = (0..at).filter(|&i| self.required(i, true)).collect();
        if owed.iter().all(|&i| self.unopened(i) || self.unclosed(i)) { owed } else { Vec::new() }
    }

    /// Recorded frame `index` is the close of an object the app has not sent: a view going away, on the UI's timing.
    fn unclosed(&self, index: usize) -> bool {
        let f = &self.frames[index];
        f.read && !f.done && matches!(&f.envelope, Some(Envelope::Call(c)) if !system(c) && closes(c))
    }

    /// The app sent nothing for QUIET while state reports held the helper's next frames: they go.
    fn quiet(&mut self) -> io::Result<Vec<Envelope>> {
        let reports: Vec<usize> = self.segment().into_iter().filter(|&i| self.report(i)).collect();
        self.let_go.extend(reports);
        // A held step that waits only for subscriptions the app did not send while it sat quiet: views that never
        // appeared in this run (a tab closed before its chat list was asked for) go with their objects' lifetimes.
        let unopened = self.unopened_before_step();
        for &index in &unopened { if self.unopened(index) { self.unsubscribed(index) } else { self.pass(index) } }
        // A call whose cancel the app did not send while it waited for its answer: it went on uncancelled.
        for cancel in self.uncancelled() { self.turns.remove(&cancel); }
        let mut out = self.emit()?;
        if !unopened.is_empty() { out.extend(self.step()?) }
        Ok(out)
    }

    /// Recorded frame `index` is a state report of the app's.
    fn report(&self, index: usize) -> bool {
        matches!(&self.frames[index].envelope, Some(Envelope::Call(c)) if self.frames[index].read && self.states.contains(&(c.route, c.call)) && selects(c))
    }

    /// The waiting test's check failed on the settled state (system.advance): a second one with nothing given since frees
    /// the holding window's next held rows, one, then as many as it freed so far (a flood comes in a few rounds).
    fn advance(&mut self) {
        let progress = self.sent.len() + self.given.len();
        if self.armed != Some(progress) { self.armed = Some(progress); return }
        self.armed = None;
        // State reports the app has not sent hold the helper's next frames: the check waits for them, so they go first.
        let reports: Vec<usize> = self.segment().into_iter().filter(|&i| self.report(i)).collect();
        if !reports.is_empty() { self.let_go.extend(reports); return }
        let Some(window) = self.window() else { return };
        let rows = self.windows[window].1.clone();
        let passed = rows.iter().filter(|i| self.freed.contains(i)).count();
        for index in rows.into_iter().filter(|&i| self.held(i)).take(passed.max(1)).collect::<Vec<_>>() { self.freed.insert(index); }
    }

    /// Recorded frame `index` is a row read inside a check window whose step the app has not reached yet and not freed, a
    /// later row of such a row's lifetime (a lifetime's rows come in order), or the helper's result to the echo of one:
    /// what the check may not see yet, while the rest goes on.
    fn held(&self, index: usize) -> bool {
        if self.stream_of.contains_key(&index) { return false }
        if self.windows.iter().all(|(step, _)| self.frames[*step].done) { return false }
        let at = match &self.frames[index].envelope {
            Some(Envelope::Result(r)) if !self.frames[index].read => match self.requests.get(&(r.route, r.call)) { Some(&at) => at, None => return false },
            _ => index,
        };
        if !(self.frames[at].read && self.before[at + 1] > self.before[at] && event(&self.rows[self.before[at]].0).is_some()) { return false }
        let ticket = ticketed(&self.rows[self.before[at]].0);
        self.windows.iter().any(|(step, rows)| !self.frames[*step].done && rows.iter().any(|&row| !self.freed.contains(&row)
            && (row == at || (row < at && ticketed(&self.rows[self.before[row]].0) == ticket))))
    }

    /// The window holding the replay now: the one of the first held row still to give.
    fn window(&self) -> Option<usize> {
        let first = self.mains[self.after(self.first())..].iter().copied().find(|&i| self.ungiven(i) && self.held(i))?;
        self.windows.iter().position(|(step, rows)| !self.frames[*step].done && rows.contains(&first))
    }

    /// Where an ask sees the world up to: the next frame the app makes or takes past what a check holds. A test's check
    /// (`poll`) goes past the steps the test reached (it sent their open) up to its next one; the app's own asks go past
    /// every step (a step is the test's progress, not the app's).
    fn ahead(&self, test: bool) -> usize {
        self.mains[self.after(self.first())..].iter().copied()
            .find(|&i| !self.aside(i) && !self.stepped.get(&i).is_some_and(|&open| !test || self.frames[open].done))
            .unwrap_or(self.frames.len())
    }

    /// The step open of the window holding the replay now.
    fn holding(&self) -> Option<usize> { self.window().map(|w| self.windows[w].0) }

    /// Recorded journal row `index` given to the app now (system.row, its ticket the app's), and not again; none while its
    /// ticket is not the app's (a lifetime of an earlier link the app has not carried yet).
    fn give_row(&mut self, index: usize) -> Option<Envelope> {
        let row = event(&self.rows[self.before[index]].0)?;
        let &ticket = self.tickets.get(&row.ticket)?;
        if row.kind == "in.slave.read" && self.renderers.contains(&row.ticket) && !self.handed(row.ticket, &row.value) { return None }
        self.given.insert(index);
        Some(note(SystemEventParams { ticket, ..row }))
    }

    /// Renderer `ticket`'s hand-back `value` (what came back on its slave) is what the app typed (CR as NL: a pty not raw
    /// yet), focus reports aside: taken from what it typed, past what else it typed. Anything goes once the app waits for
    /// its step (typing nothing meanwhile).
    fn handed(&mut self, ticket: u64, value: &[u8]) -> bool {
        let line = |bytes: &[u8]| bytes.iter().map(|&b| if b == b'\r' { b'\n' } else { b }).collect::<Vec<u8>>();
        let wanted = line(&unfocused(raw(value)));
        if wanted.is_empty() { return true }
        let typed = self.typed.entry(ticket).or_default();
        if let Some(at) = line(typed).windows(wanted.len()).position(|w| w == wanted.as_slice()) {
            typed.drain(..at + wanted.len());
            return true;
        }
        self.steps.iter().any(|&(open, row)| self.frames[open].done && row.is_some_and(|r| self.ungiven(r)))
    }

    /// Only a captured initial state before its open's result may accompany an admitted subscription.
    /// A read-only open's (`read_only`) states are its own however late after its ACK, up to the app's next frame on
    /// its object (its close).
    fn opening(&self, index: usize) -> Option<(u64, u32, usize, Vec<usize>)> {
        let Some(Envelope::Call(call)) = &self.frames[index].envelope else { return None };
        let object = subscription(call)?;
        let result = *self.results.get(&(call.route,call.call))?;
        if self.frames[result].done && !read_only(call) { return None }
        let end = if read_only(call) { self.frames.iter().enumerate().skip(index + 1).find(|(_, f)| f.read && f.envelope.as_ref().is_some_and(|e| self.names(e, object))).map_or(self.frames.len(), |(i, _)| i) } else { result };
        let states: Vec<_> = (index+1..end).filter(|&i| self.frames[i].envelope.as_ref().and_then(state_object) == Some((call.route,object))).collect();
        (!states.is_empty() && !states.iter().chain([&result]).all(|&i| self.frames[i].done)).then_some((call.route,object,result,states))
    }

    /// An admitted subscription can start independently of a test checkpoint; its initial state precedes its ACK.
    fn initial(&mut self) -> io::Result<Vec<Envelope>> {
        let mut out = Vec::new();
        for open in self.openings.clone() {
            let Some((route,object,result,states)) = self.opening(open) else { self.openings.remove(&open); continue };
            if (0..open).any(|i| !self.frames[i].done
                && self.frames[i].envelope.as_ref().and_then(state_object) == Some((route,object))) { continue }
            let independent = matches!(&self.frames[open].envelope, Some(Envelope::Call(c)) if read_only(c));
            let mut order: Vec<usize> = states.into_iter().chain(std::iter::once(result)).collect();
            if independent { order.sort() }
            for index in order.iter().copied() {
                if self.frames[index].done { continue }
                let blocked = index >= self.fence() || (0..index).any(|i| {
                    let f = &self.frames[i];
                    if f.done { return false }
                    // Another read-only object's lifetime (its open, close, ACK or state) holds nothing of this one's.
                    if independent && self.foreign(i, route, object) { return false }
                    match &f.envelope {
                        Some(Envelope::Cancel(_)) => true,
                        Some(Envelope::Call(c)) if f.read && system(c) && c.command == commands::SystemStep::ID => false,
                        Some(Envelope::Call(_)) if f.read => self.required(i,true),
                        Some(Envelope::Result(r)) => {
                            let step = self.requests.get(&(r.route,r.call)).is_some_and(|&at| matches!(&self.frames[at].envelope,Some(Envelope::Call(c)) if system(c) && c.command == commands::SystemStep::ID));
                            !step && !self.optional(i)
                        }
                        Some(Envelope::Call(_)) => true,
                        _ => false,
                    }
                });
                if blocked { break }
                let frame = &self.frames[index];
                out.push(self.give(index,frame.envelope.clone().unwrap(),frame.expected.record)?);
            }
            if order.iter().all(|&i| self.frames[i].done) { self.openings.remove(&open); }
        }
        Ok(out)
    }

    /// Once the segment is taken: the helper's recorded frames up to the app's next ones, renumbered to the app's
    /// (results to its calls; its objects in results, notifications and the helper's own calls; the app's call
    /// numbers those name).
    fn emit(&mut self) -> io::Result<Vec<Envelope>> {
        let mut out = self.flows();
        if !self.segment().is_empty() { out.extend(self.answered()?); return Ok(out) }
        for m in self.after(self.first())..self.mains.len() {
            let index = self.mains[m];
            if self.aside(index) { continue }
            if index >= self.fence() { break }
            if self.frames[index].read {
                if self.ungiven(index) && let Some(row) = self.give_row(index) { out.push(row) }
                break;
            }
            let record = self.frames[index].expected.record;
            let Some(envelope) = self.frames[index].envelope.clone() else {
                // The app may still send a run's later values before it closes; a helper that ended on its own (no close
                // of the app's in its recording) takes none.
                if !self.runs.is_empty() && !self.killed() { break }
                self.frames[index].done = true;
                self.ended = true;
                break;
            };
            if let Envelope::Result(r) = &envelope && (self.cancelled.contains(&(r.route,r.call)) || self.deferred.remove(&(r.route,r.call)))
                && let Some((_,_,live)) = self.members.iter().find(|(route,numbers,_)| *route==r.route && numbers.contains(&r.call)) {
                let live=live.clone();
                for run in self.runs.values_mut().filter(|run|run.sent.route==r.route&&run.number==r.call) { run.outcome=Some(r.outcome.clone()); }
                let Envelope::Result(answer)=self.give(index,envelope,record)? else{unreachable!()};
                out.extend(live.into_iter().map(|call|Envelope::Result(EnvelopeResult{call,..answer.clone()})));
            } else { out.push(self.give(index, envelope, record)?); }
        }
        Ok(out)
    }

    /// The recorded pass after the app frames still to come (`segment`) starts with answers to calls the app sent before
    /// all of them: those answers go now. The helper read a pass's calls in order and answered each from what came before
    /// it, so such an answer holds nothing of a call still to come; whether the app sends the next call before or after
    /// hearing it is its own timing (pty.open, then a
    /// new tab's mux.create that waits for the first tab's view). Anything else of the pass (a state, which may already
    /// reflect a later call, and every frame after it) waits for those calls as before.
    fn answered(&mut self) -> io::Result<Vec<Envelope>> {
        let Some(&pending) = self.segment().first() else { return Ok(Vec::new()) };
        let mut out = Vec::new();
        for m in self.after(self.reach())..self.mains.len() {
            let index = self.mains[m];
            if self.aside(index) { continue }
            if index >= self.fence() { break }
            let f = &self.frames[index];
            let Some(Envelope::Result(r)) = f.envelope.as_ref().filter(|_| !f.read) else { break };
            let (route, call) = (r.route, r.call);
            if !self.calls.contains_key(&(route, call)) || self.cancelled.contains(&(route, call))
                || self.requests.get(&(route, call)).is_none_or(|&asked| asked >= pending) { break }
            let (envelope, record) = (f.envelope.clone().expect("a result frame"), f.expected.record);
            out.push(self.give(index, envelope, record)?);
        }
        Ok(out)
    }

    /// Recorded `object` on `route` is a read-only open's (`read_only`).
    fn read_object(&self, route: u64, object: u32) -> bool {
        self.frames.iter().any(|f| f.read && matches!(&f.envelope, Some(Envelope::Call(c)) if c.route == route && read_only(c) && subscription(c) == Some(object)))
    }

    /// Whether `envelope` names `object`.
    fn names(&self, envelope: &Envelope, object: u32) -> bool {
        let mut named = false;
        match envelope {
            Envelope::Notify(n) => { let _ = Notify::objects(n.part, n.notify, &n.data, &mut |id| named |= id == object); }
            Envelope::Call(c) => { let _ = Command::objects(c.part, c.command, &c.params, &mut |id| named |= id == object); }
            _ => {}
        }
        named
    }

    /// Recorded frame `index` belongs to another read-only object's lifetime on `route` than `object`: its open or close,
    /// the ACK of either, or a state of it.
    fn foreign(&self, index: usize, route: u64, object: u32) -> bool {
        let f = &self.frames[index];
        let call = match &f.envelope {
            Some(Envelope::Call(c)) if f.read => Some(c),
            Some(Envelope::Result(r)) if !f.read => self.requests.get(&(r.route, r.call)).and_then(|&at| match &self.frames[at].envelope { Some(Envelope::Call(c)) => Some(c), _ => None }),
            Some(e @ Envelope::Notify(_)) if !f.read => return state_object(e).is_some_and(|(r, o)| r == route && o != object && self.read_object(r, o)),
            _ => None,
        };
        let Some(call) = call else { return false };
        if call.route != route { return false }
        let mut ids = Vec::new();
        let _ = Command::objects(call.part, call.command, &call.params, &mut |id| ids.push(id));
        matches!(ids.as_slice(), [other] if *other != object && self.read_object(route, *other)) && (read_only(call) || closes(call))
    }

    /// The recording's link ended without the app's close: its helper ended on its own (a test killed it).
    fn died(&self) -> bool { self.ended && self.killed() }

    /// The recording has no close of the app's: its helper ended on its own.
    fn killed(&self) -> bool {
        !self.frames.iter().any(|f| f.read && matches!(&f.envelope, Some(Envelope::Call(c)) if system(c) && c.command == commands::SystemClose::ID))
    }

    /// Recorded frame `index` is a subscription of the app's (an open whose effect is its object's state stream) not sent.
    fn unopened(&self, index: usize) -> bool {
        matches!(&self.frames[index].envelope, Some(Envelope::Call(c)) if self.frames[index].read && !self.frames[index].done && !system(c) && subscription(c).is_some())
    }

    /// Recorded subscription `index`'s object is named by no frame of the recording from `before` on: its lifetime is over
    /// there.
    fn over(&self, index: usize, before: usize) -> bool {
        let Some(Envelope::Call(c)) = &self.frames[index].envelope else { return false };
        let Some(object) = subscription(c) else { return false };
        !self.frames[before..].iter().any(|f| {
            let mut named = false;
            match &f.envelope {
                Some(Envelope::Notify(n)) if !f.read => { let _ = Notify::objects(n.part, n.notify, &n.data, &mut |id| named |= id == object); }
                Some(Envelope::Call(call)) if f.read => { let _ = Command::objects(call.part, call.command, &call.params, &mut |id| named |= id == object); }
                _ => {}
            }
            named
        })
    }

    /// Recorded subscription `index` passed by with its object's lifetime: its result, the helper's frames naming its
    /// object and the app's calls on it (its close).
    fn unsubscribed(&mut self, index: usize) {
        let Some(Envelope::Call(c)) = self.frames[index].envelope.clone() else { return };
        let Some(object) = subscription(&c) else { return };
        self.pass(index);
        for at in index + 1..self.frames.len() {
            if self.frames[at].done { continue }
            let mut named = false;
            match &self.frames[at].envelope {
                Some(Envelope::Notify(n)) if !self.frames[at].read => { let _ = Notify::objects(n.part, n.notify, &n.data, &mut |id| named |= id == object); }
                Some(Envelope::Call(call)) if self.frames[at].read => { let _ = Command::objects(call.part, call.command, &call.params, &mut |id| named |= id == object); }
                _ => {}
            }
            if !named { continue }
            if self.frames[at].read {
                if matches!(&self.frames[at].envelope, Some(Envelope::Call(call)) if background(call)) { self.pass(at) }
            } else { self.frames[at].done = true }
        }
    }

    /// Recorded keyed call `index` passed by (a newer one of its key was taken), with its recorded result.
    fn pass(&mut self, index: usize) {
        let Some(Envelope::Call(c)) = self.frames[index].envelope.clone() else { return };
        self.frames[index].done = true;
        if let Some(&at) = self.results.get(&(c.route, c.call)) { self.frames[at].done = true }
    }

    /// Recorded helper frame `index` given to the app now, renumbered to the app's, and not again.
    /// What went to the app, in order: what it counts as received (not the answers to its notes), and where each given
    /// frame landed in that count.
    pub fn wrote(&mut self, out: &[Envelope]) {
        for envelope in out {
            if let Envelope::Result(r) = envelope && self.noting.remove(&(r.route, r.call)) { continue }
            self.received += 1;
            if let Some((index, given)) = self.sent.get(self.wired) && given == envelope { self.landed.insert(*index, self.received); self.wired += 1; }
        }
    }

    fn give(&mut self, index: usize, envelope: Envelope, record: u64) -> io::Result<Envelope> {
        let envelope = self.renumber(envelope).ok_or_else(|| invalid(format!("record {record}: names a call or object the app did not make")))?;
        self.frames[index].done = true;
        self.sent.push((index, envelope.clone()));
        Ok(envelope)
    }

    /// The recorded answer to recorded call `call` on `route`, given now (none when the recording has none).
    fn answer(&mut self, route: u64, call: u64) -> io::Result<Option<Envelope>> {
        let Some(&index) = self.results.get(&(route, call)).filter(|&&at| !self.frames[at].done && at < self.fence()) else { return Ok(None) };
        let (envelope, record) = (self.frames[index].envelope.clone().expect("a result frame"), self.frames[index].expected.record);
        self.give(index, envelope, record).map(Some)
    }

    /// The recorded app frames not taken yet of the recorded segment frame `index` is in (its app frames between two
    /// helper frames of the recording, given or not).
    fn around(&self, index: usize) -> Vec<usize> {
        let start = (0..index).rev().find(|&i| !self.frames[i].read).map_or(0, |i| i + 1);
        (start..self.frames.len()).take_while(|&i| self.frames[i].read).filter(|&i| !self.frames[i].done).collect()
    }

    fn renumber(&self, envelope: Envelope) -> Option<Envelope> {
        let object = &mut |id: u32| self.objects.get(&id).copied().unwrap_or(id);
        let mut valid = true;
        let envelope = match envelope {
            Envelope::Result(mut r) => {
                let recorded = r.call;
                r.call = *self.calls.get(&(r.route, recorded))?;
                if let Outcome::Ok(bytes) = &r.outcome {
                    let &(part, command) = self.commands.get(&(r.route, recorded))?;
                    r.outcome = Outcome::Ok(Command::result_objects_mut(part, command, bytes, object)?);
                }
                Envelope::Result(r)
            }
            Envelope::Notify(mut n) => {
                let data = Notify::objects_mut(n.part, n.notify, &n.data, object)?;
                n.data = Notify::calls_mut(n.part, n.notify, &data, &mut |c| self.calls.get(&(n.route, c)).copied().unwrap_or_else(|| { valid = false; c }))?;
                Envelope::Notify(n)
            }
            Envelope::Call(mut c) => {
                let params = Command::objects_mut(c.part, c.command, &c.params, object)?;
                c.params = Command::calls_mut(c.part, c.command, &params, &mut |n| self.calls.get(&(c.route, n)).copied().unwrap_or_else(|| { valid = false; n }))?;
                Envelope::Call(c)
            }
            other => other,
        };
        valid.then_some(envelope)
    }

    /// The whole envelopes at the start of `buffer` (each its size, then the envelope), taken out of it.
    pub fn envelopes(buffer: &mut Vec<u8>) -> io::Result<Vec<Envelope>> {
        let (mut out, mut at) = (Vec::new(), 0);
        for _ in 0.. {
            let mut c = messages::wire::Cursor::new(&buffer[at..]);
            let Some(size) = c.varint().and_then(|size| usize::try_from(size).ok()) else { break };
            let Some(body) = c.take(size) else { break };
            out.push(Envelope::decode(body).ok_or_else(|| invalid("the app sent an envelope that does not read".into()))?);
            at = buffer.len() - c.left();
        }
        buffer.drain(..at);
        Ok(out)
    }

    /// What the replay waits for now (the recorded frame it expects next), as a divergence would name it.
    pub fn expected(&self) -> String { self.differs("nothing yet").to_string() }

    fn differs(&self, got: &str) -> io::Error {
        match self.frames.get(self.first()) {
            Some(f) => invalid(format!("record {} ({} ns): expected {}, got {got}", f.expected.record, f.expected.entry.clock,
                f.envelope.as_ref().map_or("close".into(), described))),
            None => invalid(format!("after the recorded close: got {got}")),
        }
    }
}

/// A frame as a divergence names it: its kind and name, a call with its params as this version reads them.
fn described(envelope: &Envelope) -> String {
    match envelope {
        Envelope::Call(call) => match captures::public_envelope(envelope, None) {
            Ok(Envelope::Call(public)) => format!("{} {:?}", captures::label(envelope), Command::read(public.part, public.command, &public.params)),
            _ => format!("call route={} number={} part={} command={} (unknown or malformed private payload)", call.route, call.call, call.part, call.command),
        },
        Envelope::Cancel(c) => format!("{} route={} call={}", captures::label(envelope), c.route, c.call),
        // A grant (permission.ask's answer) with its capabilities, which an app answers from its own state; any other
        // result by its outcome's kind and size only (its values may be private).
        Envelope::Result(r) => format!("{} route={} call={} {}", captures::label(envelope), r.route, r.call, match &r.outcome {
            Outcome::Ok(bytes) => messages::api::PermissionDecision::decode(bytes).and_then(|d| d.capabilities)
                .map_or_else(|| format!("ok ({} bytes)", bytes.len()), |grant| format!("grant {grant:?}")),
            Outcome::Error(message) => format!("error {message:?}"),
            other => format!("{other:?}"),
        }),
        other => captures::label(other),
    }
}

/// Application ownership and successful checks shared by every helper in one recorded case.
mod applications {
//! The case-wide application state machine. No model values or host I/O belong here.
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use messages::{api::{Call, Envelope, EnvelopeCall, EnvelopeResult, Outcome, SystemCallParams, SystemValue}, value::{self, View}};

pub struct Recording {
    pub edges: Vec<Edge>,
    pub windows: Vec<SystemCallParams>,
    pub opens: BTreeMap<String,String>,
    invocations:Vec<(u64,String)>,
    previous:BTreeMap<String,String>,
    pub starts: usize,
    pub recorder: Option<u64>,
    pub observed: BTreeSet<u64>,
    pub finished: bool,
    pub metadata: BTreeMap<u64, BTreeSet<usize>>,
    pub outputs: BTreeMap<u64, BTreeMap<usize, u64>>,
    /// Receipt positions (start, received) of the helper frames paired() folded.
    pub folded: BTreeSet<(u64, u64)>,
    pub immutable:BTreeMap<u64,BTreeSet<u64>>,
    pub epochs: BTreeMap<u64, u64>,
    pub actions: Actions,
    pub callers: bool,
    pub origins: BTreeMap<(u64,u64,u64),Caller>,
    pub continuations: bool,
    pub resumes: BTreeMap<(String,u64),Vec<Frontier>>,
    pub sequence: Continuations,
}

/// The recorded continuations in their order, and which one each the replay sent took. As steps are, they are told
/// apart by their order: a continuation named by its step's source line (`step.File.swift:LINE`) takes the first
/// recorded one not taken yet that reads the same, the line for reports only (docs/replay.md: a test edit that moves
/// lines leaves its recordings valid).
#[derive(Clone,Default)]
pub struct Continuations { order:Vec<(String,u64)>, taken:BTreeMap<(String,u64),(String,u64)> }

impl Continuations {
    pub fn record(&mut self,key:(String,u64)){self.order.push(key)}
    /// The recorded continuation the replay's `live` one is: none when it has none left or was sent before.
    pub fn take(&mut self,live:&(String,u64))->Option<(String,u64)>{
        let file=|name:&str|name.rsplit_once(':').filter(|(file,line)|!file.is_empty()&&!line.is_empty()&&line.bytes().all(|b|b.is_ascii_digit())).map(|(file,_)|file.to_string());
        if self.taken.contains_key(live){return None}
        let found=self.order.iter().find(|recorded|!self.taken.values().any(|taken|taken==*recorded)
            &&(recorded.0==live.0||file(&recorded.0).is_some_and(|f|Some(f)==file(&live.0)))).cloned()?;
        self.taken.insert(live.clone(),found.clone());Some(found)
    }
    /// The recorded continuation `live` took.
    pub fn of(&self,live:&(String,u64))->Option<&(String,u64)>{self.taken.get(live)}
}

impl Recording {
    /// What each business source may have received at `frontier`: a source the frontier lacks was not started there, so nothing.
    fn caps(&self,frontier:&[Frontier])->BTreeMap<u64,u64>{(0..self.starts as u64).filter(|start|Some(*start)!=self.recorder).map(|start|(start,frontier.iter().find(|cut|cut.start==start).map_or(0,|cut|cut.received))).collect()}
}

/// Metadata-free captures retain the existing reader and scheduler. A new contract must be complete on every source;
/// a synthetic Close from an unfinished old LINK cannot certify a new source's EOF/application boundary.
pub fn load(folder: &std::path::Path) -> io::Result<Option<Recording>> {
    let paths = super::inputs(folder)?;
    let mut sources = paths.iter().map(|path| path.read(false).map(|v|v.0)).collect::<io::Result<Vec<_>>>()?;
    let present = sources.iter().flatten().any(|frame| frame.read && frame.envelope.as_ref().is_some_and(|e| match e {
        Envelope::Call(call) => super::io(call).is_some_and(|p| p.kind.starts_with("replay.application.") || p.kind.starts_with("replay.check")), _ => false,
    }));
    if !present { return Ok(None) }
    sources = paths.iter().map(|path| path.read(true).map(|v|v.0)).collect::<io::Result<Vec<_>>>()?;
    let mut result = Recording { continuations:false,resumes:BTreeMap::new(),sequence:Continuations::default(),callers:false,origins:BTreeMap::new(),previous:BTreeMap::new(),folded:BTreeSet::new(),edges: Vec::new(), windows: Vec::new(), opens:BTreeMap::new(),invocations:Vec::new(), starts:paths.len(), recorder:None, observed:BTreeSet::new(), finished:false,metadata: BTreeMap::new(), outputs: BTreeMap::new(),immutable:BTreeMap::new(), epochs: BTreeMap::new(), actions:Actions::default() };
    result.recorder=paths.iter().position(|path|path.recorder).map(|start|start as u64);
    for (start, frames) in sources.iter().enumerate() {
        if !frames.last().is_some_and(|frame| frame.envelope.is_none()) { return Err(invalid("application source has no genuine LINK close")) }
        let start = start as u64;
        if paths[start as usize].epoch.is_some(){result.observed.insert(start);}
        let mut requests=BTreeMap::new();
        for (at,frame) in frames.iter().enumerate(){
            if frame.read&&let Some(Envelope::Call(call))=&frame.envelope&&let Some(params)=super::io(call).filter(|p|p.kind.starts_with("replay.application.")||p.kind.starts_with("replay.check")){
                if requests.insert((call.route,call.call),(at,params)).is_some(){return Err(invalid("duplicate native application request"))}
            }
        }
        let mut internal = BTreeSet::new();
        for (_, (at, params)) in &requests {
            internal.insert(*at);
            if let Some(edge) = Edge::read(params)? { result.edges.push(edge) }
            else if params.kind == "replay.application.action" { result.actions.insert(params)?; }
            else if params.kind == "replay.application.continuations.1" {
                if result.continuations||Some(start)!=result.recorder||params.value.as_ref().and_then(|v|value::view(v).unsigned())!=Some(1){return Err(invalid("invalid continuation recording contract"))}
                result.continuations=true;
            }
            else if params.kind == "replay.application.continuation" {
                let view=value::view(params.value.as_ref().ok_or_else(||invalid("continuation missing value"))?);
                let key=(text(view,"name")?,number(view,"index")?);
                let cuts=view.get("before").and_then(View::array).ok_or_else(||invalid("continuation missing frontier"))?.map(Frontier::read).collect::<io::Result<Vec<_>>>()?;
                result.sequence.record(key.clone());
                if Some(start)!=result.recorder||result.resumes.insert(key,cuts).is_some(){return Err(invalid("duplicate or foreign continuation"))}
            }
            else if params.kind == "replay.application.callers.1" {
                if result.callers||Some(start)!=result.recorder||params.value.as_ref().and_then(|v|value::view(v).unsigned())!=Some(1){return Err(invalid("invalid caller recording contract"))}
                result.callers=true;
            }
            else if params.kind == "replay.application.caller" {
                let caller=Caller::read(value::view(params.value.as_ref().ok_or_else(||invalid("caller fact missing value"))?))?;
                if Some(start)!=result.recorder||result.origins.insert((caller.source.start,caller.route,caller.call),caller).is_some(){return Err(invalid("duplicate or foreign caller fact"))}
            }
            else if params.kind == "replay.check" { result.windows.push(params.clone()) }
            else if params.kind == "replay.check.open" {
                let view=value::view(params.value.as_ref().ok_or_else(||invalid("check open missing value"))?);
                let owner=text(view,"owner")?;let name=text(view,"name")?;
                if let Some(params)=result.windows.last(){
                    let previous=text(value::view(params.value.as_ref().ok_or_else(||invalid("successful check missing owner"))?),"owner")?;
                    result.previous.insert(owner.clone(),previous);
                }
                result.invocations.push((start,owner.clone()));
                if result.opens.insert(owner,name).is_some(){return Err(invalid("duplicate native check invocation"))}
            }
            else if params.kind == "replay.application.finish" {
                if result.finished{return Err(invalid("duplicate application finish fact"))}result.finished=true;
                if number(value::view(params.value.as_ref().ok_or_else(||invalid("finish missing value"))?),"starts")?!=paths.len() as u64 {return Err(invalid("application finish source count differs"))}
            }
            else if params.kind == "replay.application.source" {
                let view = value::view(params.value.as_ref().ok_or_else(|| invalid("application source missing value"))?);
                let source=number(view,"start")?;let epoch=number(view,"epoch")?;
                if (result.recorder.is_some()&&result.recorder!=Some(start))||(result.recorder.is_none()&&source!=start)
                    || !paths.get(source as usize).is_some_and(|input|input.epoch.is_none_or(|expected|expected==epoch))
                    || result.epochs.insert(source,epoch).is_some(){return Err(invalid("duplicate, foreign or stale source binding"))}
            }
            else { return Err(invalid("unknown application metadata contract")) }
        }
        for (at, frame) in frames.iter().enumerate() {
            if !frame.read && let Some(Envelope::Result(reply)) = &frame.envelope && requests.contains_key(&(reply.route, reply.call)) { internal.insert(at); }
        }
        for (id,(request,_)) in &requests {
            let replies=frames.iter().enumerate().filter_map(|(at,frame)|if !frame.read&&let Some(Envelope::Result(reply))=&frame.envelope&&(reply.route,reply.call)==*id{Some((at,reply))}else{None}).collect::<Vec<_>>();
            if replies.len()!=1||replies[0].0<=*request||!matches!(&replies[0].1.outcome,Outcome::Ok(bytes)if messages::api::SystemCall::decode(bytes).is_some_and(|v|v==messages::api::SystemCall::default())){
                return Err(invalid("application metadata needs exactly one successful acknowledgement before close"))
            }
            if frames.iter().any(|frame|frame.read&&matches!(&frame.envelope,Some(Envelope::Cancel(cancel))if(cancel.route,cancel.call)==*id)){return Err(invalid("native application metadata was cancelled"))}
        }
        let facts=frames.iter().filter_map(|frame|if frame.read&&let Some(Envelope::Call(call))=&frame.envelope&&super::io(call).is_some_and(|p|p.kind.starts_with("value.")&&p.at.is_none()&&p.result.is_some()&&p.error.is_none()){Some((call.route,call.call))}else{None}).collect::<BTreeSet<_>>();
        let mut received = 0;
        for (at, frame) in frames.iter().enumerate() {
            // What paired() folded the app received when it recorded, and receives no more: received, as facts are.
            for _ in 0..frame.folded { received += 1; result.folded.insert((start, received)); }
            if !frame.read && frame.envelope.is_some() && !internal.contains(&at) {
                received += 1; result.outputs.entry(start).or_default().insert(at, received);
                if matches!(&frame.envelope,Some(Envelope::Result(reply))if facts.contains(&(reply.route,reply.call))&&matches!(&reply.outcome,Outcome::Ok(bytes)if messages::api::SystemCall::decode(bytes).is_some_and(|v|v==messages::api::SystemCall::default()))){result.immutable.entry(start).or_default().insert(received);}
            }
        }
        result.metadata.insert(start, internal);
    }
    // The journal has one native Outbox lease, transferred only after the earlier helper ended. Its start order,
    // rather than timestamps, is the global edge order. The typed constructor validates every pair/drop.
    Applications::new(result.edges.clone())?;
    if !result.finished||result.epochs.len()!=paths.len(){return Err(invalid("incomplete application source/finalization contract"))}
    let mut counts=BTreeMap::<(String,Vec<u8>),u64>::new();
    for params in sources.iter().flatten().filter(|frame|frame.read).filter_map(|frame|match &frame.envelope{Some(Envelope::Call(call))=>super::io(call),_=>None}) {
        if params.operation.is_some()&&(params.result.is_some()||params.error.is_some()) {
            *counts.entry((params.kind,params.value.map(|v|v.encoded()).unwrap_or_default())).or_default()+=1;
        }
    }
    for ((kind,input,index),before) in &result.actions.0 {
        if counts.get(&(kind.clone(),input.clone())).is_none_or(|count|index>=count)
            ||before.iter().any(|cut|Some(cut.start)==result.recorder||!result.epochs.contains_key(&cut.start)
                ||cut.received>result.outputs.get(&cut.start).and_then(|outputs|outputs.values().max()).copied().unwrap_or(0)) {
            return Err(invalid("action frontier has no recorded operation or input owner"))
        }
    }
    for (&(start,route,call),caller) in &result.origins {
        if !result.callers||Some(start)==result.recorder||result.epochs.get(&start)!=Some(&caller.epoch)
            ||(!caller.owner.0.is_empty()&&!result.opens.contains_key(&caller.owner.0))
            ||caller.owner.1.as_ref().is_some_and(|parent|!result.outputs.get(&parent.start).is_some_and(|outputs|outputs.values().any(|received|*received==parent.received)))
            ||caller.source.received>result.outputs.get(&start).and_then(|v|v.values().max()).copied().unwrap_or(0)
            ||!sources.get(start as usize).is_some_and(|frames|frames.iter().any(|frame|frame.read&&matches!(&frame.envelope,Some(Envelope::Call(c))if(c.route,c.call)==(route,call)&&!super::system(c)))) {
            return Err(invalid("caller fact has no recorded request, check or source generation"))
        }
    }
    if result.callers {
        for (start,frames) in sources.iter().enumerate().filter(|(start,_)|Some(*start as u64)!=result.recorder) {
            if frames.iter().any(|frame|frame.read&&matches!(&frame.envelope,Some(Envelope::Call(c))if !super::system(c)&&!result.origins.contains_key(&(start as u64,c.route,c.call)))) {
                return Err(invalid("business request missing its caller fact"))
            }
        }
    }
    let mut resume_indices=BTreeMap::<&str,u64>::new();
    for ((name,index),cuts) in &result.resumes {
        let next=resume_indices.entry(name).or_default();
        if !result.continuations||*index!=*next
            ||cuts.windows(2).any(|pair|pair[0].start>=pair[1].start)
            ||cuts.iter().any(|cut|Some(cut.start)==result.recorder||!result.epochs.contains_key(&cut.start)
                ||cut.received>result.outputs.get(&cut.start).and_then(|outputs|outputs.values().max()).copied().unwrap_or(0)
                ||cut.admitted!=0&&!sources[cut.start as usize].iter().any(|frame|frame.read&&matches!(&frame.envelope,Some(Envelope::Call(call))if call.call==cut.admitted))) {
            return Err(invalid("continuation has no recorded source, admission or predecessor"))
        }
        *next+=1;
    }
    Ok(Some(result))
}

fn exhausted(peer:&mut super::Peer)->io::Result<()>{
    let count=peer.sent.len();peer.finish()?;
    if peer.sent.len()!=count{return Err(invalid("application finish would discard recorded outputs"))}Ok(())
}

fn invalid(message: impl Into<String>) -> io::Error { io::Error::new(io::ErrorKind::InvalidData, message.into()) }
fn result(call: &EnvelopeCall, data: Vec<u8>) -> Envelope { Envelope::Result(EnvelopeResult { route: call.route, call: call.call, outcome: Outcome::Ok(data) }) }
fn text(view:View<'_>,field:&str)->io::Result<String>{view.get(field).and_then(View::string).filter(|s|!s.is_empty()).map(str::to_owned).ok_or_else(||invalid(format!("application metadata: missing {field}")))}
fn number(view: View<'_>, field: &str) -> io::Result<u64> {
    view.get(field).and_then(View::unsigned).ok_or_else(|| invalid(format!("application metadata: missing {field}")))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Source { pub start: u64, pub received: u64 }
impl Source {
    fn read(view: View<'_>) -> io::Result<Self> { Ok(Self { start: number(view, "start")?, received: number(view, "received")? }) }
    fn value(self) -> SystemValue { value::map(vec![("start", value::unsigned(self.start)), ("received", value::unsigned(self.received))]) }
}

#[derive(Clone, Debug)]
pub struct Caller { source:Source, epoch:u64, route:u64, call:u64, pub(super) owner:super::CallerOwner }
impl Caller {
    pub(super) fn read(view:View<'_>)->io::Result<Self> {
        Ok(Self { source:Source::read(view.get("source").ok_or_else(||invalid("caller missing source"))?)?,
            epoch:number(view,"epoch")?,route:number(view,"route")?,call:number(view,"call")?,
            owner:(view.get("owner").and_then(View::string).ok_or_else(||invalid("caller missing owner"))?.into(),
                view.get("parent").map(Source::read).transpose()?) })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Scope { pub consumer: String, pub epoch: u64, pub route: u64, pub object: u64 }
impl Scope {
    fn read(view: View<'_>) -> io::Result<Self> {
        Ok(Self { consumer: view.get("consumer").and_then(View::string).filter(|s| !s.is_empty())
            .ok_or_else(|| invalid("application metadata: missing consumer"))?.into(),
            epoch: number(view, "epoch")?, route: number(view, "route")?, object: number(view, "object")? })
    }
    fn value(&self) -> SystemValue { value::map(vec![("consumer", value::text(&self.consumer)), ("epoch", value::unsigned(self.epoch)),
        ("route", value::unsigned(self.route)), ("object", value::unsigned(self.object))]) }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Token { pub source: Source, pub ordinal: u64, pub scope: Scope }
impl Token {
    pub fn read(view: View<'_>) -> io::Result<Self> {
        Ok(Self { source: Source::read(view.get("source").ok_or_else(|| invalid("application metadata: missing source"))?)?,
            ordinal: number(view, "ordinal")?, scope: Scope::read(view.get("scope").ok_or_else(|| invalid("application metadata: missing scope"))?)? })
    }
    pub fn value(&self) -> SystemValue { value::map(vec![("source", self.source.value()), ("ordinal", value::unsigned(self.ordinal)), ("scope", self.scope.value())]) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frontier { pub start: u64, pub received: u64, pub admitted: u64, pub applied: u64, pub active: BTreeSet<u64> }
impl Frontier {
    fn read(view: View<'_>) -> io::Result<Self> {
        let active = view.get("active").and_then(View::array).ok_or_else(|| invalid("application snapshot missing active pairs"))?
            .map(|v| v.unsigned().ok_or_else(|| invalid("invalid active application ordinal"))).collect::<io::Result<BTreeSet<_>>>()?;
        let result = Self { start: number(view, "start")?, received: number(view, "received")?, admitted: number(view, "admitted")?, applied: number(view, "applied")?, active };
        if result.active.iter().any(|ordinal| *ordinal > result.applied) { return Err(invalid("active application was not begun")) }
        Ok(result)
    }
}

pub(super) type Admitted=BTreeMap<u64,BTreeMap<u64,Option<usize>>>;
/// `value` is a check whose snapshot names a call its source (still open) has not brought yet.
pub(super) fn overtakes(value:&Envelope,admitted:&Admitted,closed:&BTreeSet<u64>)->bool {
    let Envelope::Call(call)=value else{return false};
    let Some(params)=super::io(call) else{return false};
    let (snapshot,name)=match (params.kind.as_str(),&params.result){
        ("replay.check.started",None)=>(params.value.as_ref(),"before"),
        ("replay.check",Some(result))=>(Some(result),"after"),
        _=>return false,
    };
    let Some(cuts)=snapshot.and_then(|snapshot|value::view(snapshot).get(name)).and_then(View::array) else{return false};
    cuts.filter_map(|cut|Frontier::read(cut).ok())
        .any(|cut|cut.admitted!=0&&!closed.contains(&cut.start)&&!admitted.get(&cut.start).is_some_and(|calls|calls.contains_key(&cut.admitted)))
}

/// Strict external actions have independent kind/input streams. Each holds only the business inputs the app had
/// not received when that action began; invoking another stream cannot remove its cause.
#[derive(Clone, Default)]
pub struct Actions(BTreeMap<(String,Vec<u8>,u64),Vec<Frontier>>);
impl Actions {
    pub(super) fn insert(&mut self,params:&SystemCallParams)->io::Result<()> {
        let view=value::view(params.value.as_ref().ok_or_else(||invalid("action frontier missing value"))?);
        let kind=text(view,"kind")?;
        if kind.starts_with("observe.")||kind.starts_with("replay.")||kind.starts_with("value."){return Err(invalid("an observation is not a strict action"))}
        let input=view.get("input").and_then(View::bytes).ok_or_else(||invalid("action frontier missing encoded input"))?.to_vec();
        if messages::api::SystemValue::decode(&input).is_none(){return Err(invalid("action input does not read"))}
        let index=number(view,"index")?;
        let before=view.get("before").and_then(View::array).ok_or_else(||invalid("action frontier missing sources"))?.map(Frontier::read).collect::<io::Result<Vec<_>>>()?;
        if before.windows(2).any(|pair|pair[0].start>=pair[1].start){return Err(invalid("duplicate or unordered action source"))}
        if self.0.insert((kind,input,index),before).is_some(){return Err(invalid("duplicate strict action frontier"))}
        Ok(())
    }
    pub(super) fn cap(&self,start:u64)->Option<u64> {
        self.0.values().map(|before|before.iter().find(|cut|cut.start==start).map_or(0,|cut|cut.received)).min()
    }
    pub(super) fn invoke(&mut self,params:&SystemCallParams) {
        if let Some(index)=params.at {self.0.remove(&(params.kind.clone(),params.value.as_ref().map(|v|v.encoded()).unwrap_or_default(),index));}
    }
}

pub type Prefixes = BTreeMap<Vec<(u64,u64,BTreeSet<u64>)>,Vec<usize>>;
pub struct Window { pub owner:String,pub name:String,pub marker: (u64, u64), pub before: Vec<Frontier>, pub after: Vec<Frontier>, pub range: std::ops::Range<usize>,paths:Vec<std::ops::Range<usize>>,run:Vec<Token>,previous:Option<String> }
impl Window {
    pub fn read(params: &SystemCallParams, edges: &[Edge], prefixes:&Prefixes) -> io::Result<Self> {
        let input = value::view(params.value.as_ref().ok_or_else(|| invalid("check missing marker"))?);
        let marker = input.get("marker").ok_or_else(|| invalid("check missing marker"))?;
        let result = value::view(params.result.as_ref().ok_or_else(|| invalid("check missing successful snapshot"))?);
        let array = |name| result.get(name).and_then(View::array).ok_or_else(|| invalid("check missing frontier"))?
            .map(Frontier::read).collect::<io::Result<Vec<_>>>();
        let before = array("before")?;let after = array("after")?;
        let starts = Self::cut(&before, prefixes)?;let ends = Self::cut(&after, prefixes)?;
        let declared = result.get("applications").and_then(View::array).ok_or_else(|| invalid("check missing actual application run"))?
            .map(Token::read).collect::<io::Result<Vec<_>>>()?;
        let mut paths = Vec::new();
        let token:fn(&Edge)->&Token=|edge|match edge{Edge::Begin{token,..}|Edge::End(token)=>token};
        for begin in starts {
            if declared.is_empty() {
                if ends.binary_search(&begin).is_ok(){paths.push(begin..begin);}
                continue
            }
            if edges.get(begin).map(token)!=declared.first(){continue}
            let mut seen=BTreeSet::new();let mut count=0;
            for end in begin+1..=edges.len() {
                let item=token(&edges[end-1]);
                if seen.insert(item) {if declared.get(count)!=Some(item){break}count+=1;}
                if count==declared.len()&&ends.binary_search(&end).is_ok(){paths.push(begin..end);}
            }
        }
        if paths.is_empty(){return Err(invalid("check application run differs from the captured paired edges"))}
        let range=paths.iter().map(|p|p.start).min().unwrap()..paths.iter().map(|p|p.end).max().unwrap();
        Ok(Self { owner:text(input,"owner")?,name:text(input,"name")?,marker: (number(marker, "start")?, number(marker, "call")?), before, after, range,paths,run:declared,previous:None })
    }

    fn prune(windows:&mut [Window])->io::Result<()>{
        let indices=windows.iter().enumerate().map(|(at,w)|(w.owner.clone(),at)).collect::<BTreeMap<_,_>>();
        let mut minimum=Vec::new();let mut earlier=Vec::new();
        for (at,window) in windows.iter_mut().enumerate(){
            let previous=window.previous.as_ref().map(|owner|indices.get(owner).copied().filter(|index|*index<at).ok_or_else(||invalid("check open has no prior successful owner"))).transpose()?;
            let floor=previous.map_or(0,|index|minimum[index]);let end=minimum.last().copied().unwrap_or(0);
            window.paths.retain(|path|path.start>=floor&&path.end>=end);
            minimum.push(window.paths.iter().map(|path|path.end).min().ok_or_else(||invalid("successful windows have no monotone callback path"))?);
            earlier.push(previous);
        }
        let mut ceiling=usize::MAX;let mut bounds=vec![usize::MAX;windows.len()];
        for (at,window) in windows.iter_mut().enumerate().rev(){
            window.paths.retain(|path|path.end<=ceiling.min(bounds[at]));
            ceiling=window.paths.iter().map(|path|path.end).max().ok_or_else(||invalid("successful windows have no monotone callback path"))?;
            if let Some(previous)=earlier[at]{bounds[previous]=bounds[previous].min(window.paths.iter().map(|path|path.start).max().unwrap());}
            window.range=window.paths.iter().map(|path|path.start).min().unwrap()..window.paths.iter().map(|path|path.end).max().unwrap();
        }
        Ok(())
    }
    fn actual(frontiers:&[Frontier],edges:&[Edge],started:&BTreeSet<Token>,prefixes:&Prefixes,strict:Option<&BTreeSet<usize>>,completed:&BTreeSet<Token>)->io::Result<usize>{
        for cut in frontiers{
            let begun=started.iter().filter(|token|token.source.start==cut.start).map(|token|token.ordinal).collect::<BTreeSet<_>>();
            let active=started.difference(completed).filter(|token|token.source.start==cut.start).map(|token|token.ordinal).collect::<BTreeSet<_>>();
            if cut.applied!=begun.last().copied().unwrap_or(0)||!cut.active.is_subset(&active){return Err(invalid("actual snapshot does not name its genuinely started callbacks"))}
        }
        let mut floor=0;let mut ceiling=edges.len();let mut seen=BTreeSet::new();
        for (at,edge) in edges.iter().enumerate(){if let Edge::Begin{token,..}=edge{
            if started.contains(token){floor=floor.max(at+1);seen.insert(token.clone());}else if strict.is_none_or(|strict|strict.contains(&at)){ceiling=ceiling.min(at);}
        }}
        if seen!=*started{return Err(invalid("actual start has no captured callback"))}
        let mut found=None;
        for at in Self::cut(frontiers,prefixes)?{
            if at>=floor&&at<=ceiling&&found.replace(at).is_some(){return Err(invalid("ambiguous actual callback prefix"))}
        }
        found.ok_or_else(||invalid("actual begun callbacks do not name an application prefix"))
    }
    fn cut(frontiers: &[Frontier], prefixes:&Prefixes) -> io::Result<Vec<usize>> {
        let mut by_source = BTreeMap::new();
        for cut in frontiers {
            if by_source.insert(cut.start,cut).is_some() { return Err(invalid("duplicate snapshot source")) }
        }
        let key=by_source.into_values().filter(|cut|cut.applied!=0||!cut.active.is_empty()).map(|cut|(cut.start,cut.applied,cut.active.clone())).collect::<Vec<_>>();
        prefixes.get(&key).cloned().ok_or_else(||invalid("snapshot is not an actual global application prefix"))
    }

    pub fn prefixes(edges:&[Edge])->io::Result<Prefixes>{
        let mut states = BTreeMap::<u64,(u64,BTreeSet<u64>)>::new();let mut prefixes = Prefixes::from([(vec![],vec![0])]);
        for (at,edge) in edges.iter().enumerate() {
            let (token,begin) = match edge { Edge::Begin{token,..}=>(token,true),Edge::End(token)=>(token,false) };
            let (applied,active) = states.entry(token.source.start).or_default();
            if begin { *applied=(*applied).max(token.ordinal);if !active.insert(token.ordinal){return Err(invalid("duplicate application begin"))} }
            else if !active.remove(&token.ordinal){return Err(invalid("application end without begin"))}
            let key=states.iter().map(|(&source,(applied,active))|(source,*applied,active.clone())).collect();
            prefixes.entry(key).or_default().push(at+1);
        }
        Ok(prefixes)
    }
}

#[derive(Clone, Debug)]
pub enum Edge { Begin { token: Token, coalesced: Vec<Token> }, End(Token) }
impl Edge {
    pub fn read(params: &SystemCallParams) -> io::Result<Option<Self>> {
        if !matches!(params.kind.as_str(), "replay.application.begin" | "replay.application.end") { return Ok(None) }
        let view = value::view(params.value.as_ref().ok_or_else(|| invalid("application metadata: missing value"))?);
        let token = Token::read(view)?;
        if params.kind.ends_with(".end") { return Ok(Some(Self::End(token))) }
        let mut coalesced = match view.get("coalesced") {
            None => Vec::new(),
            Some(values) => values.array().ok_or_else(|| invalid("application metadata: coalesced is not a list"))?
                .map(Token::read).collect::<io::Result<Vec<_>>>()?,
        };
        if let Some(inputs) = view.get("inputs") {
            let inputs = inputs.array().ok_or_else(|| invalid("application inputs are not a list"))?
                .map(Token::read).collect::<io::Result<Vec<_>>>()?;
            if inputs.last() != Some(&token) || inputs.iter().any(|input| input.scope != token.scope || input.source.start != token.source.start)
                || inputs.windows(2).any(|pair| pair[0].source.received >= pair[1].source.received) {
                return Err(invalid("application batch is not the observed ordered input sequence"))
            }
            // An input member selects its original WHOLE synchronous callback, rather than becoming an obsolete
            // standalone application. The final member's receipt includes all preceding same-source callbacks.
            coalesced.extend(inputs.into_iter().filter(|input| input != &token));
        }
        Ok(Some(Self::Begin { token, coalesced }))
    }
}

/// Each exact output emitted to one client owns one slot. Replay-only replies have no captured source position;
/// they still occupy a real slot and cannot be confused with a later captured notification.
#[derive(Default)]
pub struct Receipts { slots: BTreeMap<u64, Vec<Option<u64>>>, native:BTreeMap<u64,(BTreeSet<u64>,u64)> }
impl Receipts {
    pub fn emitted(&mut self, start: u64, recorded: Option<u64>) -> Source {
        if let Some(recorded)=recorded{self.native.entry(start).or_default().0.insert(recorded);}
        let slots = self.slots.entry(start).or_default(); slots.push(recorded);
        Source { start, received: slots.len() as u64 }
    }
    pub fn recorded(&self, source: Source) -> io::Result<Source> {
        let at = usize::try_from(source.received).ok().and_then(|n| n.checked_sub(1)).ok_or_else(|| invalid("invalid receipt position"))?;
        self.slots.get(&source.start).and_then(|slots| slots.get(at)).copied().flatten()
            .map(|received| Source { received, ..source }).ok_or_else(|| invalid("application refers to an input without a captured position"))
    }
    fn prefix(&self,start:u64,position:u64)->io::Result<u64>{
        let slots=self.slots.get(&start).map(Vec::as_slice).unwrap_or(&[]);
        if position>slots.len() as u64{return Err(invalid("application frontier exceeds emitted output"))}
        Ok(slots[..position as usize].iter().flatten().last().copied().unwrap_or(0))
    }
    fn live(&self, source: Source) -> Option<Source> {
        self.slots.get(&source.start)?.iter().rposition(|recorded| *recorded == Some(source.received))
            .map(|n| Source { received: n as u64 + 1, ..source })
    }
}

/// Only a captured successful window may limit the native application edges. Without metadata the caller keeps
/// its established Peer path; constructing an empty/new plan does not classify old traffic as metadata.
pub struct Applications {
    edges: Vec<Edge>,
    at: usize,
    limit: usize,
    aliases: BTreeMap<(Scope, Source), Token>,
    tokens: BTreeMap<(Scope, Source), Vec<Token>>,
    pending: BTreeMap<Token, (u64, EnvelopeCall, Token)>,
    accepted: BTreeMap<Token, Token>,
    completed: BTreeSet<Token>,
    started:BTreeSet<Token>,
    owners:BTreeMap<Token,(u64,u64,u64)>,
    closed: BTreeSet<u64>,
    canceled: BTreeSet<Token>,
    ordered: bool,
    strict:Option<BTreeSet<usize>>,
    pub receipts: Receipts,
}

/// The existing Peers retain ownership of protocol effects and object pairing. This owner adds only the represented
/// output positions and cross-source application permissions; it cannot manufacture model state or match a request.
struct Attempt { before:Vec<Frontier>,run:Vec<Token>,prior:BTreeSet<Token>,active:bool }
enum Wake { Waiting(EnvelopeCall), Complete, Cancelled }
pub struct Case {
    inputs:BTreeMap<Source,usize>,
    pub(super) recording: Recording,
    applications: Applications,
    pub(super) peers: BTreeMap<u64, super::Peer>,
    used: BTreeMap<u64, BTreeSet<usize>>,
    epochs: BTreeMap<u64, (u64, u64)>,
    pub(super) caps: BTreeMap<u64, u64>,
    queued: BTreeMap<u64, std::collections::VecDeque<(Envelope, Option<u64>)>>,
    computed: BTreeMap<(u64, u64, u64), (u16, u16, Outcome)>,
    admitted:Admitted,
    pub(super) windows:Vec<Window>,
    pub(super) window:usize,
    opened:BTreeSet<String>,
    wakes:BTreeMap<(String,u64),Wake>,
    attempts:BTreeMap<String,Attempt>,
    bindings:BTreeMap<String,(String,String)>,
    reserved:BTreeSet<String>,
    checked:BTreeSet<String>,
    finalized:bool,
    supplied:bool,
    facts:BTreeSet<(u64,u64)>,
    closed:BTreeSet<u64>,
    actions:Actions,
    callers:BTreeMap<(u64,u64,u64),super::CallerOwner>,
    waiting:BTreeMap<(u64,u64,u64),Vec<Envelope>>,
    /// Checks that came before a call they name (`overtakes`), each with its link.
    early:Vec<(u64,Envelope)>,
    resumes:BTreeMap<(String,u64),Vec<Frontier>>,
    resuming:BTreeMap<(String,u64),(u64,EnvelopeCall)>,
    resumed:BTreeSet<(String,u64)>,
    sequence:Continuations,
    pure: fn(&messages::api::Command) -> Option<Outcome>,
}

impl Case {
    pub fn open(folder: &std::path::Path, pure: fn(&messages::api::Command) -> Option<Outcome>) -> io::Result<Option<Self>> {
        let Some(recording) = load(folder)? else { return Ok(None) };
        // Without the recorder (a stdio case's edges on its own link) the plain peer orders by the app's echoed ends.
        if recording.recorder.is_none() { return Ok(None) }
        // Capture pairs were validated by load; replay owns the current real callbacks independently.
        let mut applications = Applications::new(Vec::new())?;
        let prefixes=Window::prefixes(&recording.edges)?;
        let mut windows=recording.windows.iter().map(|params|Window::read(params,&recording.edges,&prefixes)).collect::<io::Result<Vec<_>>>()?;for window in &mut windows{window.previous=recording.previous.get(&window.owner).cloned();}Window::prune(&mut windows)?;
        let mut owners=BTreeSet::new();let mut end=0;
        for window in &windows{
            if recording.opens.get(&window.owner)!=Some(&window.name)||!owners.insert(window.owner.clone())||window.range.end<end{return Err(invalid("invalid successful check ownership/order"))}
            end=window.range.end;
        }
        applications.unconstrained();
        let caps=windows.first().map(|window|recording.caps(&window.before)).unwrap_or_default();
        let observers:BTreeSet<&str>=recording.edges.iter().flat_map(|edge|{
            let (token,coalesced)=match edge {Edge::Begin{token,coalesced}=>(token,coalesced.as_slice()),Edge::End(token)=>(token,&[][..])};
            std::iter::once(token).chain(coalesced)
        }).map(|token|token.scope.consumer.as_str()).collect();
        let mut peers = BTreeMap::new();
        for start in 0..recording.starts {
            let mut peer = super::Peer::open(folder, start)?;
            // The helper's fixture I/O is replayed on a start's own link (`served`), not across a case's applications.
            if !peer.fixture.is_empty() { return Err(invalid("an application case's recorded fixture I/O is not replayed")) }
            if let Some(metadata) = recording.metadata.get(&(start as u64)) {
                for &at in metadata { peer.frames[at].done = true; }
                peer.observations.extend(metadata);
            }
            peer.values.retain(|value| !value.kind.starts_with("replay.application.") && !value.kind.starts_with("replay.check"));
            peer.streams.retain(|(kind, _), _| !kind.starts_with("replay.application.") && !kind.starts_with("replay.check"));
            peer.values.push(SystemCallParams{kind:"replay.application.contract".into(),result:Some(value::unsigned(if recording.recorder.is_some(){2}else{1})),..Default::default()});
            peer.values.push(SystemCallParams{kind:"replay.application.observers.1".into(),result:Some(value::list(observers.iter().map(|label|value::text(label)).collect())),..Default::default()});
            if recording.callers {
                peer.values.push(SystemCallParams{kind:"replay.application.callers.1".into(),result:Some(value::unsigned(1)),..Default::default()});
                peer.origins.extend(recording.origins.iter().filter(|((source,_,_),_)|*source==start as u64).map(|((_,route,call),caller)|((*route,*call),caller.owner.clone())));
            }
            if recording.continuations {peer.values.push(SystemCallParams{kind:"replay.application.continuations.1".into(),result:Some(value::unsigned(1)),..Default::default()});}
            peers.insert(start as u64, peer);
        }
        // The app sends a state report and asks an observation as often as its UI or its polls do: their replies'
        // native physical ACK slots are not receive obligations; the requests/outcomes remain owned and checked by Peer.
        let mut facts:BTreeSet<_>=recording.folded.iter().copied().chain(peers.iter().flat_map(|(&start,peer)|recording.outputs.get(&start).into_iter().flat_map(move|outputs|outputs.iter().filter_map(move|(&at,&received)|
            matches!(&peer.frames[at].envelope,Some(Envelope::Result(reply))if peer.states.contains(&(reply.route,reply.call))||peer.requests.get(&(reply.route,reply.call))
                .is_some_and(|&request|matches!(&peer.frames[request].envelope,Some(Envelope::Call(call))if super::io(call).is_some_and(|p|super::observes_io(&p))))).then_some((start,received)))))).collect();
        // A successful Step's unit ACK carries no model input. Its request and reply remain mandatory;
        // replay excludes this exact control reply from Source's data receipts, as it does check metadata.
        let markers=windows.iter().map(|window|window.marker).collect::<BTreeSet<_>>();
        let mut acknowledgements=BTreeMap::new();
        for (&start,peer) in &peers {
            for (&at,&received) in recording.outputs.get(&start).into_iter().flatten() {
                if let Some(Envelope::Result(reply))=&peer.frames[at].envelope&&reply.route==0&&markers.contains(&(start,reply.call)) {
                    if !matches!(&reply.outcome,Outcome::Ok(bytes)if bytes.is_empty())||acknowledgements.insert((start,reply.call),received).is_some(){return Err(invalid("successful Step needs exactly one unit ACK"))}
                }
            }
        }
        for window in &windows {
            let peer=&peers[&window.marker.0];
            let at=*peer.requests.get(&(0,window.marker.1)).ok_or_else(||invalid("successful Step has no recorded request"))?;
            if !matches!(&peer.frames[at].envelope,Some(Envelope::Call(call))if super::system(call)&&call.command==messages::api::commands::SystemStep::ID){return Err(invalid("successful check marker is not a SystemStep"))}
            let received=*acknowledgements.get(&window.marker).ok_or_else(||invalid("successful Step has no recorded ACK"))?;
            facts.insert((window.marker.0,received));
        }
        let inputs=recording.outputs.iter().flat_map(|(&start,outputs)|outputs.iter().map(move|(&at,&received)|(Source{start,received},at))).collect();
        let actions=recording.actions.clone();
        let resumes=recording.resumes.clone();
        let sequence=recording.sequence.clone();
        Ok(Some(Self { resumes,sequence,resuming:BTreeMap::new(),resumed:BTreeSet::new(),callers:BTreeMap::new(),waiting:BTreeMap::new(),early:Vec::new(),inputs,recording, applications, peers, used: BTreeMap::new(), epochs: BTreeMap::new(), caps, queued: BTreeMap::new(), computed: BTreeMap::new(), admitted:BTreeMap::new(),windows,window:0,opened:BTreeSet::new(),wakes:BTreeMap::new(),attempts:BTreeMap::new(),bindings:BTreeMap::new(),reserved:BTreeSet::new(),checked:BTreeSet::new(),finalized:false,supplied:false,facts,closed:BTreeSet::new(),actions,pure }))
    }

    /// Source registration is a real generation binding, before application admission. It is not inferred from the
    /// first model callback (which could itself be stale). Each source owns exactly one existing Objects epoch.
    pub fn source(&mut self, start: u64, live: u64, recorded: u64) -> io::Result<()> {
        if !self.peers.contains_key(&start) || self.epochs.insert(start, (live, recorded)).is_some() {
            return Err(invalid("duplicate or unknown application source generation"))
        }
        // The app starts its helpers concurrently with its checks: one the recording bound only after a check succeeded
        // (absent from that window) can bind here before it. A window lacks such a source as it lacks one not started:
        // at its birth, nothing received or applied (as Recording::caps reads it), up to the first window naming it.
        if Some(start)!=self.recording.recorder {
            for window in self.windows.iter_mut().skip(self.window).take_while(|window|!window.after.iter().any(|cut|cut.start==start)) {
                for cuts in [&mut window.before,&mut window.after] {
                    cuts.push(Frontier{start,received:0,admitted:0,applied:0,active:BTreeSet::new()});cuts.sort_by_key(|cut|cut.start);
                }
            }
        }
        Ok(())
    }

    fn normalized(&self, mut token: Token) -> io::Result<Token> {
        let (live, recorded) = self.epochs.get(&token.source.start).ok_or_else(|| invalid("application source generation was not registered"))?;
        if token.scope.epoch != *live { return Err(invalid("stale application object generation")) }
        token.scope.epoch = *recorded;
        if token.scope.object != 0 {
            let peer = self.peers.get(&token.source.start).ok_or_else(|| invalid("unknown application source"))?;
            let object = u32::try_from(token.scope.object).map_err(|_| invalid("invalid application object"))?;
            token.scope.object = u64::from(*peer.aliases.get(&object).ok_or_else(|| invalid("application object has no protocol pairing"))?);
        }
        Ok(token)
    }

    pub(super) fn output(&mut self, start: u64, values: Vec<Envelope>) -> io::Result<()> {
        let peer = self.peers.get(&start).ok_or_else(|| invalid("unknown replay source"))?;
        let used = self.used.entry(start).or_default();
        for mut value in values {
            // `give` owns the exact captured notification/output index. An extra keyed result can share its
            // recorded result, but a synthetic replay-only result remains an explicit unrepresented slot.
            let at = peer.sent.iter().find_map(|(at, sent)| (!used.contains(at) && *sent == value).then_some(*at))
                .or_else(|| match &value {
                    Envelope::Result(reply) => peer.calls.iter().find_map(|(&(route, call), &live)| (route == reply.route && live == reply.call)
                        .then(|| peer.results.get(&(route, call)).copied()).flatten()),
                    _ => None,
                });
            if let Some(at) = at { used.insert(at); }
            if matches!(&value, Envelope::Notify(n) if n.part!=messages::api::commands::SystemStep::PART) && at.is_none() { return Err(invalid("notification has no exact captured output owner")) }
            let received = at.and_then(|at| self.recording.outputs.get(&start)?.get(&at).copied());
            if let Envelope::Result(recorded) = &value && let Some((part, command, outcome)) = self.computed.remove(&(start, recorded.route, recorded.call)) {
                let actual = Envelope::Result(EnvelopeResult { outcome, ..recorded.clone() });
                if captures::public_envelope(&actual, Some((part, command)))? != value { return Err(invalid("pure helper result differs from the recording")) }
                value = actual;
            }
            let queue=self.queued.entry(start).or_default();
            let at=received.map(|received|queue.iter().rposition(|(_,other)|other.is_some_and(|other|other<=received)).map_or(0,|at|at+1)).unwrap_or(queue.len());
            queue.insert(at,(value,received));
        }
        Ok(())
    }

    pub fn start(&mut self, start: u64) -> io::Result<Vec<(u64, Envelope)>> {
        let outputs = self.peers.get_mut(&start).ok_or_else(|| invalid("unknown helper start"))?.start()?;
        self.output(start, outputs)?; self.release()
    }

    fn error(&self,start:u64,phase:&str,error:io::Error)->io::Error {
        let window=self.windows.get(self.window);
        let name=window.map_or("case completion",|window|window.name.as_str());
        let marker=window.map_or(0,|window|window.marker.1);
        let next=self.peers.get(&start).and_then(|peer|peer.frames.iter().find(|frame|frame.read&&!frame.done)).and_then(|frame|frame.envelope.as_ref()).map(captures::label).unwrap_or_else(||"close".into());
        let edge=self.applications.started.difference(&self.applications.completed).next().map(|token|{
            format!("active callback source {} receipt {} ordinal {} epoch {} route {} object {}",token.source.start,token.source.received,token.ordinal,token.scope.epoch,token.scope.route,token.scope.object)
        }).unwrap_or_else(||"no active callback".into());
        let head=self.queued.get(&start).and_then(|queue|queue.front()).map(|(value,receipt)|format!("{} receipt {:?}",captures::label(value),receipt)).unwrap_or_else(||"empty".into());
        let wake=self.wakes.iter().find_map(|((_,source),wake)|match wake{Wake::Waiting(call)if *source==start=>Some(format!("route {} call {}",call.route,call.call)),_=>None}).unwrap_or_else(||"none".into());
        let sources=window.into_iter().flat_map(|window|self.sources(&window.after).into_iter().take(8).map(|cut|{
            let slots=self.applications.receipts.slots.get(&cut.start).map(Vec::as_slice).unwrap_or(&[]);
            let last=slots.iter().flatten().last().copied().unwrap_or(0);
            let needed=self.cut(cut.start,cut.received).ok();
            let endpoint=needed.and_then(|received|self.inputs.get(&Source{start:cut.start,received}).copied());
            let peer=self.peers.get(&cut.start);
            let done=endpoint.and_then(|at|peer?.frames.get(at).map(|frame|frame.done));
            let sent=endpoint.map(|at|peer.is_some_and(|peer|peer.sent.iter().any(|(sent,_)|*sent==at)));
            let live=needed.and_then(|received|self.applications.receipts.live(Source{start:cut.start,received})).map(|source|source.received);
            let first=peer.and_then(|peer|peer.frames.get(peer.first()).map(|frame|{
                let id=match &frame.envelope{Some(Envelope::Call(call))=>Some((call.route,call.call)),Some(Envelope::Result(reply))=>Some((reply.route,reply.call)),Some(Envelope::Cancel(cancel))=>Some((cancel.route,cancel.call)),_=>None};
                format!("{}:{} read{} {:?}",peer.first(),frame.envelope.as_ref().map(captures::label).unwrap_or_else(||"close".into()),frame.read,id)
            })).unwrap_or_else(||"none".into());
            let queued=self.queued.get(&cut.start).and_then(|queue|queue.front()).map(|(envelope,received)|{
                let id=match envelope{Envelope::Result(reply)=>Some((reply.route,reply.call)),_=>None};
                format!("{} {:?} {:?}",captures::label(envelope),received,id)
            }).unwrap_or_else(||"empty".into());
            let state=match self.wakes.get(&(window.owner.clone(),cut.start)){Some(Wake::Waiting(_))=>"waiting",Some(Wake::Complete)=>"complete",Some(Wake::Cancelled)=>"cancelled",None=>"none"};
            let callbacks=self.applications.started.iter().filter(|token|token.source.start==cut.start).fold(Vec::<&Token>::new(),|mut last,token|{
                let at=last.partition_point(|old|old.ordinal>token.ordinal);
                if at<4{last.insert(at,token);last.truncate(4);}last
            }).into_iter().map(|token|format!("{} receipt{} ordinal{} route{} object{} live{:?} epoch{} live{:?} completed{}",
                token.scope.consumer.chars().take(64).collect::<String>(),token.source.received,token.ordinal,token.scope.route,token.scope.object,
                u32::try_from(token.scope.object).ok().and_then(|object|peer?.objects.get(&object).copied()),token.scope.epoch,self.epochs.get(&cut.start).map(|epoch|epoch.0),self.applications.completed.contains(token))).collect::<Vec<_>>().join("; ");
            let objects=peer.map(|peer|peer.objects.iter().take(4).map(|(&native,&live)|(native,live)).collect::<Vec<_>>()).unwrap_or_default();
            format!("source{} slots{} native{} after{} needed{:?} endpoint(done{:?},sent{:?},live{:?}) cap{:?} closed{} wake{} first[{}] queued[{}] callbacks[{}] objects{:?}",cut.start,slots.len(),last,cut.received,needed,done,sent,live,self.caps.get(&cut.start),self.closed.contains(&cut.start),state,first,queued,callbacks,objects)
        })).collect::<Vec<_>>().join("; ");
        io::Error::new(error.kind(),format!("{} step {} helper {} phase {}: {}; next {}; {}; queued {} cap {:?}; pending wake {}; drained{}; sources [{}]",
            name.chars().take(128).collect::<String>(),marker,start,phase,error,next,edge,head,self.caps.get(&start),wake,self.applications.drained(),sources))
    }

    fn invocation(&self,view:View<'_>)->io::Result<(String,String)> {
        let owner=text(view,"owner")?;let name=text(view,"name")?;
        let (native,actual)=self.bindings.get(&owner).ok_or_else(||invalid("check control has no current invocation binding"))?;
        if actual!=&name{return Err(invalid(format!("current check invocation changed its name: actual {:?} expected {:?}; owner {:?}",name.chars().take(128).collect::<String>(),actual.chars().take(128).collect::<String>(),owner.chars().take(64).collect::<String>())))}
        Ok((native.clone(),self.recording.opens[native].clone()))
    }

    /// The app's frame on link `start`. A check goes over the recorder's link and names the last call each source
    /// admitted on its own: on a busy machine it can arrive first. It waits for that call, as a call does for its caller.
    pub fn send(&mut self, start: u64, value: Envelope) -> io::Result<Vec<(u64, Envelope)>> {
        if let Envelope::Cancel(cancel)=&value&&let Some(at)=self.early.iter().position(|(link,held)|*link==start&&matches!(held,Envelope::Call(call)if (call.route,call.call)==(cancel.route,cancel.call))) {
            self.early.remove(at);return Ok(Vec::new())
        }
        if overtakes(&value,&self.admitted,&self.closed){self.early.push((start,value));return Ok(Vec::new())}
        let mut outputs=self.accept(start,value)?;
        while let Some(at)=self.early.iter().position(|(_,held)|!overtakes(held,&self.admitted,&self.closed)) {
            let(link,held)=self.early.remove(at);outputs.extend(self.accept(link,held)?);
        }
        Ok(outputs)
    }

    fn accept(&mut self, start: u64, value: Envelope) -> io::Result<Vec<(u64, Envelope)>> {
        let phase=captures::label(&value);
        let answer=(|| {
        if let Envelope::Call(call)=&value&&let Some(params)=super::io(call)&&matches!(params.kind.as_str(),"replay.application.continuation"|"replay.application.continuation.end") {
            if !self.recording.continuations||call.route!=0||self.closed.contains(&start)||!self.epochs.contains_key(&start)||params.result.is_some()||params.error.is_some()||params.at.is_some(){return Err(invalid("continuation on foreign source or with foreign result"))}
            let view=value::view(params.value.as_ref().ok_or_else(||invalid("current continuation missing value"))?);
            let live=(text(view,"name")?,number(view,"index")?);
            if params.kind.ends_with(".end") {
                let key=self.sequence.of(&live).cloned().ok_or_else(||invalid("continuation end before its boundary"))?;
                if Some(start)!=self.recording.recorder||!self.resumed.remove(&key)||self.resumes.remove(&key).is_none(){return Err(invalid("continuation end before its boundary"))}
                let mut output=vec![(start,result(call,messages::api::SystemCall::default().encoded()))];output.extend(self.progress()?);return Ok(output)
            }
            if Some(start)!=self.recording.recorder {
                if !self.sequence.of(&live).is_some_and(|key|self.resumed.contains(key)){return Err(invalid("source continuation before its boundary"))}
                return Ok(vec![(start,result(call,messages::api::SystemCall::default().encoded()))])
            }
            let Some(key)=self.sequence.take(&live) else {return Err(invalid("unknown or duplicate continuation"))};
            if !self.resumes.contains_key(&key)||self.resumed.contains(&key)||self.resuming.insert(key,(start,call.clone())).is_some(){return Err(invalid("unknown or duplicate continuation"))}
            return self.progress()
        }
        if let Envelope::Call(call)=&value&&let Some(params)=super::io(call)&&params.kind=="replay.application.caller" {
            if !self.recording.callers||Some(start)!=self.recording.recorder{return Err(invalid("caller control on foreign recorder"))}
            let caller=Caller::read(value::view(params.value.as_ref().ok_or_else(||invalid("current caller missing value"))?))?;
            let source=caller.source.start;
            if Some(source)==self.recording.recorder||self.closed.contains(&source)||self.epochs.get(&source).map(|v|v.0)!=Some(caller.epoch){return Err(invalid("caller control has stale source generation"))}
            if caller.source.received>self.applications.receipts.slots.get(&source).map_or(0,|slots|slots.len() as u64){return Err(invalid("caller frontier exceeds delivered input"))}
            let check=if caller.owner.0.is_empty(){String::new()}else{self.bindings.get(&caller.owner.0).ok_or_else(||invalid("caller has no check invocation binding"))?.0.clone()};
            let owner=(check,caller.owner.1.map(|parent|self.applications.receipts.recorded(parent)).transpose()?);
            let key=(source,caller.route,caller.call);
            if self.callers.insert(key,owner).is_some(){return Err(invalid("duplicate current caller fact"))}
            let mut outputs=vec![(start,result(call,messages::api::SystemCall::default().encoded()))];
            for envelope in self.waiting.remove(&key).unwrap_or_default(){outputs.extend(self.send(source,envelope)?);}
            return Ok(outputs)
        }
        if self.recording.callers {
            let request=match &value {
                Envelope::Call(call)if !super::system(call)=>Some((start,call.route,call.call)),
                Envelope::Cancel(cancel)if self.waiting.contains_key(&(start,cancel.route,cancel.call))=>Some((start,cancel.route,cancel.call)),
                _=>None,
            };
            if let Some(key)=request&&!self.callers.contains_key(&key) {
                self.waiting.entry(key).or_default().push(value);return Ok(vec![])
            }
        }
        if let Envelope::Cancel(call)=&value&&let Some((_,wake))=self.wakes.iter_mut().find(|((_,source),wake)|*source==start&&matches!(wake,Wake::Waiting(pending)if pending.route==call.route&&pending.call==call.call)){
            *wake=Wake::Cancelled;return Ok(vec![])
        }
        if let Envelope::Cancel(call) = &value && self.applications.cancel(start, call.route, call.call) { return Ok(Vec::new()) }
        if let Envelope::Call(call)=&value&&let Some(params)=super::io(call){
            if params.kind.starts_with("replay.check") {
                if call.route!=0||self.closed.contains(&start)||!self.peers.contains_key(&start)||(Some(start)!=self.recording.recorder&&!self.epochs.contains_key(&start)){
                    return Err(invalid("check control has foreign or ended source generation"))
                }
                if params.kind=="replay.check.open" {
                    let view=value::view(params.value.as_ref().ok_or_else(||invalid("check open missing value"))?);
                    let owner=text(view,"owner")?;let name=text(view,"name")?;
                    if !self.bindings.contains_key(&owner) {
                        let (source,native)=self.recording.invocations.get(self.bindings.len()).ok_or_else(||invalid("extra current check invocation"))?;
                        let expected=&self.recording.opens[native];
                        let location=|name:&str|name.rsplit_once(':').is_some_and(|(file,line)|!file.is_empty()&&!line.is_empty()&&line.bytes().all(|c|c.is_ascii_digit()));
                        if *source!=start||(&name!=expected&&!(location(&name)&&location(expected))){return Err(invalid(format!("current check invocation differs from next native invocation: source {} expected {}; actual name {:?} expected {:?}; owner {:?}",start,source,name.chars().take(128).collect::<String>(),expected.chars().take(128).collect::<String>(),owner.chars().take(64).collect::<String>())))}
                        self.bindings.insert(owner,(native.clone(),name));
                    }
                }
            }

            if params.kind=="replay.check.open"{
                let view=value::view(params.value.as_ref().ok_or_else(||invalid("check open missing value"))?);
                let (owner,name)=self.invocation(view)?;
                if self.recording.opens.get(&owner)!=Some(&name)||self.checked.contains(&owner){
                    return Err(invalid(format!("unknown or completed check invocation: source {} route {} call {}; actual name {:?} owner {:?}; recorded name {:?}; already checked {}; expected owner {:?} source {:?}",
                        start,call.route,call.call,text(view,"name")?.chars().take(128).collect::<String>(),text(view,"owner")?.chars().take(64).collect::<String>(),self.recording.opens.get(&owner).map(|name|name.chars().take(128).collect::<String>()),self.checked.contains(&owner),self.windows.get(self.window).map(|window|window.owner.chars().take(64).collect::<String>()),self.windows.get(self.window).map(|window|window.marker.0))))
                }
                self.reserved.insert(owner);
                let mut output=vec![(start,result(call,messages::api::SystemCall::default().encoded()))];
                output.extend(self.progress()?);return Ok(output)
            }
            if params.kind=="replay.check.started"{
                let view=value::view(params.value.as_ref().ok_or_else(||invalid("check actual start missing value"))?);
                let (owner,name)=self.invocation(view)?;
                let window=self.windows.get(self.window).ok_or_else(||invalid("check actual start has no current window"))?;
                if window.owner!=owner||window.name!=name||!self.reserved.contains(&owner){return Err(invalid("check actual start has no reserved invocation"))}
                let before=view.get("before").and_then(View::array).ok_or_else(||invalid("attempt missing before"))?.map(Frontier::read).collect::<io::Result<Vec<_>>>()?;
                let registered=self.epochs.keys().copied().filter(|start|Some(*start)!=self.recording.recorder).collect::<Vec<_>>();
                if before.iter().map(|cut|cut.start).collect::<Vec<_>>()!=registered{return Err(invalid("attempt does not name its registered business sources"))}
                let expected=window.before.iter().filter(|cut|registered.contains(&cut.start)).cloned().collect::<Vec<_>>();
                let actual=self.snapshots(view,"before",&expected,window.marker)?;
                let last=self.project(&self.sources(&window.after))?;
                if actual.iter().any(|cut|last.iter().find(|last|last.start==cut.start).is_none_or(|last|cut.received>last.received)){
                    return Err(invalid("actual attempt crossed successful input boundary"))
                }
                let prior=self.applications.started.difference(&self.applications.completed).filter(|token|before.iter().any(|cut|cut.start==token.source.start&&token.ordinal<=cut.applied&&!cut.active.contains(&token.ordinal))).cloned().collect();
                self.attempts.insert(owner.clone(),Attempt{before,run:vec![],prior,active:self.opened.contains(&owner)});
                let mut output=vec![(start,result(call,messages::api::SystemCall::default().encoded()))];output.extend(self.progress()?);return Ok(output)
            }
            if params.kind=="replay.check.end"{
                if params.result.is_some()||params.error.is_some()||params.at.is_some(){return Err(invalid("check consumption has foreign result or index"))}
                let view=value::view(params.value.as_ref().ok_or_else(||invalid("check consumption missing invocation"))?);
                let (owner,name)=self.invocation(view)?;
                let window=self.windows.get(self.window).ok_or_else(||invalid("check consumption has no current window"))?;
                let marker=view.get("marker").ok_or_else(||invalid("check consumption missing marker"))?;
                if call.route!=0||start!=self.recording.recorder.unwrap_or(window.marker.0)||self.closed.contains(&start)||!self.epochs.contains_key(&start){return Err(invalid("check consumption has foreign or ended control source"))}
                if window.owner!=owner||window.name!=name||!self.checked.contains(&owner)||number(marker,"start")?!=window.marker.0||!self.owns(window.marker.0,number(marker,"call")?,window.marker){return Err(invalid("check consumption does not own its validated Step"))}
                self.window+=1;
                self.caps=self.windows.get(self.window).map(|window|self.recording.caps(&window.before)).unwrap_or_default();
                let mut outputs=vec![(start,result(call,messages::api::SystemCall::default().encoded()))];outputs.extend(self.progress()?);return Ok(outputs)
            }
            if params.kind=="replay.check"{
                let view=value::view(params.value.as_ref().ok_or_else(||invalid("check missing invocation"))?);
                let (owner,name)=self.invocation(view)?;
                let window=self.windows.get(self.window).ok_or_else(||invalid("check wake has no current window"))?;
                if window.owner!=owner||window.name!=name||!self.reserved.contains(&owner){return Err(invalid("check wake does not own current window"))}
                let marker=view.get("marker").ok_or_else(||invalid("check wake missing marker"))?;
                let source=number(marker,"start")?;let number=number(marker,"call")?;
                if source!=window.marker.0{return Err(invalid("check wake marker has foreign Step source"))}
                if params.result.is_none(){
                    if call.route!=0||self.closed.contains(&start)||!self.epochs.contains_key(&start)||!self.sources(&window.after).iter().any(|cut|cut.start==start){return Err(invalid("check wake has foreign or ended source"))}
                    if self.wakes.contains_key(&(owner.clone(),start)){return Err(invalid("duplicate check wake"))}
                    self.wakes.insert((owner.clone(),start),Wake::Waiting(call.clone()));
                    return self.progress()
                }
                if !self.owns(source,number,window.marker){return Err(invalid("check echo marker is not its admitted Step"))}
                if self.sources(&window.after).iter().any(|cut|!self.closed.contains(&cut.start)&&!matches!(self.wakes.get(&(owner.clone(),cut.start)),Some(Wake::Complete))){return Err(invalid("check echo before source wakes completed"))}
                self.check(&params)?;
                let mut output=vec![(start,result(call,messages::api::SystemCall::default().encoded()))];
                output.extend(self.progress()?);return Ok(output)
            }
            if params.kind=="replay.application.started"{
                let token=self.normalized(Token::read(value::view(params.value.as_ref().ok_or_else(||invalid("actual start missing token"))?))?)?;
                if Some(token.source.start)==self.recording.recorder||start!=self.recording.recorder.unwrap_or(token.source.start)||token.ordinal==0{return Err(invalid("current callback has foreign metadata owner"))}
                let mut token=token;
                token.source=self.applications.receipts.recorded(token.source)?;
                let peer=self.peers.get(&token.source.start).ok_or_else(||invalid("current callback has unknown source"))?;
                let at=*self.inputs.get(&token.source).ok_or_else(||invalid("current callback has no delivered input"))?;
                let envelope=peer.frames[at].envelope.as_ref().ok_or_else(||invalid("current callback input has no envelope"))?;
                let mut objects=Vec::new();
                let route=match envelope{
                    Envelope::Notify(note)=>{messages::api::Notify::objects(note.part,note.notify,&note.data,&mut|object|objects.push(object)).ok_or_else(||invalid("current callback notification does not decode"))?;note.route},
                    Envelope::Result(reply)=>{
                        let request=peer.requests.get(&(reply.route,reply.call)).and_then(|&at|peer.frames[at].envelope.as_ref());
                        let Some(Envelope::Call(request))=request else{return Err(invalid("current callback result has no request"))};
                        messages::api::Command::objects(request.part,request.command,&request.params,&mut|object|objects.push(object)).ok_or_else(||invalid("current callback request does not decode"))?;reply.route
                    },
                    _=>return Err(invalid("current callback is not an actual input")),
                };
                if token.scope.route!=route||(token.scope.object==0&&!objects.is_empty())||(token.scope.object!=0&&!objects.contains(&u32::try_from(token.scope.object).map_err(|_|invalid("current callback object does not fit"))?)){
                    return Err(invalid("current callback route/object differs from input"))
                }
                if self.applications.started.iter().any(|old|old.ordinal==token.ordinal){return Err(invalid("duplicate current callback ordinal"))}
                self.applications.accepted.insert(token.clone(),token.clone());
                self.applications.started.insert(token.clone());
                self.applications.edges.push(Edge::Begin{token:token.clone(),coalesced:vec![]});
                self.touched(token,true)?;
                let ready=Vec::new();
                let mut outputs=vec![(start,result(call,messages::api::SystemCall::default().encoded()))];outputs.extend(self.answers(ready)?);outputs.extend(self.release()?);return Ok(outputs)
            }
            if params.kind=="replay.application.finish"{
                if !self.resumes.is_empty()||!self.resuming.is_empty(){return Err(invalid("application finish before recorded continuations"))}
                if self.finalized||number(value::view(params.value.as_ref().ok_or_else(||invalid("finish missing value"))?),"starts")?!=self.peers.len() as u64{return Err(invalid("invalid final application source count"))}
                if self.epochs.len()!=self.peers.len()||self.window!=self.windows.len(){return Err(invalid("application finish missing sources or successful checks"))}
                for source in 0..self.recording.starts as u64{if !self.applications.close(source).is_empty(){return Err(invalid("finalization before pending application cancellation"))}}
                self.applications.finish()?;
                if self.queued.values().any(|queue|!queue.is_empty())||!self.computed.is_empty(){return Err(invalid("application finish has unreleased results"))}
                self.finalized=true;return Ok(vec![(start,result(call,messages::api::SystemCall::default().encoded()))])
            }
        }
        if let Envelope::Call(call) = &value && let Some(params) = super::io(call) && params.kind == "replay.application.source" {
            let view = value::view(params.value.as_ref().ok_or_else(|| invalid("application source missing value"))?);
            let source=number(view,"start")?;
            if (self.recording.recorder.is_some()&&self.recording.recorder!=Some(start))||(self.recording.recorder.is_none()&&source!=start){return Err(invalid("application registration on foreign control peer"))}
            let recorded=*self.recording.epochs.get(&source).ok_or_else(||invalid("unrecorded application source generation"))?;
            self.source(source,number(view,"epoch")?,recorded)?;
            let mut output=vec![(start,result(call,messages::api::SystemCall::default().encoded()))];
            output.extend(self.release()?);return Ok(output)
        }
        if let Envelope::Call(call) = &value && let Some(params) = super::io(call) && let Some(edge) = Edge::read(&params)? {
            let ready = match edge {
                Edge::Begin { token, coalesced } => {
                    if !coalesced.is_empty() { return Err(invalid("replay caller cannot assert native coalescing facts")) }
                    let token = self.normalized(token)?;
                    self.applications.begin(start, call.clone(), token)?
                }
                Edge::End(token) => { let mut token = self.normalized(token)?;token.source=self.applications.receipts.recorded(token.source)?;let ready=self.applications.end(token.clone())?;self.applications.edges.push(Edge::End(token.clone()));self.touched(token,false)?;ready },
            };
            let mut outputs = self.answers(ready)?;
            if params.kind.ends_with(".end") {
                outputs.push((start, result(call, messages::api::SystemCall { result: Some(value::null()), ..Default::default() }.encoded())));
            }
            outputs.extend(self.release()?);return Ok(outputs)
        }
        if self.peers.get(&start).is_none_or(|peer|peer.unanswered(&value).is_none())
            && let Envelope::Call(call) = &value && let Some(outcome) = messages::api::Command::read(call.part, call.command, &call.params).as_ref().and_then(self.pure) {
            self.computed.insert((start, call.route, call.call), (call.part, call.command, outcome));
        }
        let call=if let Envelope::Call(call)=&value{Some(call.clone())}else{None};
        // Indexed System.call answers belong to independent recorded I/O streams (see journal).
        // They have no captured output position: the native result was carried in the request.
        let advancing=call.as_ref().is_some_and(|call|call.route==0&&super::system(call)&&call.command==messages::api::commands::SystemAdvance::ID);
        if advancing{
            let window=self.windows.get(self.window).ok_or_else(||invalid("advance outside a successful window"))?;
            if self.closed.contains(&start)||!self.epochs.contains_key(&start)||!self.attempts.contains_key(&window.owner)||!self.sources(&window.after).iter().any(|cut|cut.start==start){return Err(invalid("advance has no current owned source attempt"))}
        }
        let independent=call.as_ref().filter(|call|super::io(call).is_some_and(|params|params.at.is_some())).map(|call|(call.route,call.call)).or_else(||advancing.then(||{let call=call.as_ref().unwrap();(call.route,call.call)}));
        let supplies=matches!(&value,Envelope::Call(call)if messages::api::Command::read(call.part,call.command,&call.params).is_some_and(|c|matches!(c,messages::api::Command::System(messages::api::command::System::Values(_)))));
        let peer=self.peers.get_mut(&start).ok_or_else(||invalid("unknown helper start"))?;let fact=independent.and_then(|_|call.as_ref()).and_then(super::io).and_then(|params|{
            let at=usize::try_from(params.at?).ok()?;
            let (answer,frame)=peer.streams.get(&super::stream(&params))?.get(at).or_else(||peer.streams.get(&super::stream(&params))?.last())?;
            if answer.result.is_none()&&answer.error.is_none(){return None}
            let request=peer.frames[(*frame)?].envelope.as_ref()?;
            let Envelope::Call(request)=request else{return None};
            let result=peer.results.get(&(request.route,request.call))?;
            if !matches!(&peer.frames[*result].envelope,Some(Envelope::Result(reply)) if matches!(&reply.outcome,Outcome::Ok(bytes) if messages::api::SystemCall::decode(bytes).is_some_and(|value|value==messages::api::SystemCall::default()))){return None}
            self.recording.outputs.get(&start)?.get(result).copied()
        });
        // Keyed calls retain their existing state-stream/coalescing semantics. Caller ownership distinguishes
        // unkeyed commands whose identical payloads otherwise pair different object lifetimes by arrival order.
        let owner=call.as_ref().filter(|call|!super::system(call)&&super::key(call).is_none())
            .and_then(|call|self.callers.get(&(start,call.route,call.call))).cloned();
        let outputs=if let Some(owner)=owner{peer.send_owned(value,owner)?}else{peer.send(value)?};
        if Some(start)==self.recording.recorder&&let Some(params)=call.as_ref().and_then(super::io){self.actions.invoke(&params);}
        let advanced=advancing&&peer.armed.is_none();
        if let Some(position)=fact{self.facts.insert((start,position));}
        if supplies{self.supplied=true;}
        if let Some(call)=call.filter(|_|!advancing){
            let recorded=peer.calls.iter().find_map(|(&(route,number),&live)|(route==call.route&&live==call.call).then(||peer.requests.get(&(route,number)).copied()).flatten());
            if self.admitted.entry(start).or_default().insert(call.call,recorded).is_some(){return Err(invalid("duplicate live ordinary admission"))}
        }
        let (answers,outputs):(Vec<_>,Vec<_>)=outputs.into_iter().partition(|envelope|matches!(envelope,Envelope::Result(reply)if independent==Some((reply.route,reply.call))));
        self.output(start, outputs)?;
        if advanced&&let Some(window)=self.windows.get(self.window)&&!self.opened.contains(&window.owner){
            if !self.attempts.contains_key(&window.owner)||!self.epochs.contains_key(&start){return Err(invalid("advance has no active source attempt"))}
            let limit=self.sources(&window.after).iter().find(|cut|cut.start==start).ok_or_else(||invalid("advance source outside successful window"))?.received;
            let cap=self.caps.get(&start).copied().unwrap_or(0);
            let before=window.before.iter().find(|cut|cut.start==start).map_or(0,|cut|cut.received);
            let passed=self.applications.receipts.slots.get(&start).into_iter().flatten().flatten().filter(|&&receipt|receipt>before&&receipt<=cap).count();
            if let Some(receipt)=self.queued.get(&start).into_iter().flatten().filter_map(|(_,receipt)|*receipt).filter(|receipt|*receipt>cap&&*receipt<=limit).take(passed.max(1)).last(){self.caps.insert(start,receipt);}
        }

        let mut released=self.progress()?;
        for answer in answers{
            if !advancing{self.applications.receipts.emitted(start,None);}released.push((start,answer));
        }
        Ok(released)
        })();
        answer.map_err(|error|self.error(start,&phase,error))
    }

    fn close(&mut self,start:u64)->io::Result<()> {
        if self.waiting.keys().any(|(source,_,_)|*source==start){return Err(invalid("source EOF before caller facts"))}
        if !self.closed.insert(start){return Err(invalid("source EOF twice"))}
        if self.wakes.iter().any(|((_,source),wake)|*source==start&&matches!(wake,Wake::Waiting(_))){return Err(invalid("source EOF before successful Step wake"))}
        if !self.applications.close(start).is_empty()||self.applications.accepted.iter().any(|(token,_)|token.source.start==start&&!self.applications.completed.contains(token)){
            return Err(invalid("source EOF before application cancellation/completion"))
        }
        if self.queued.get(&start).is_some_and(|queue|!queue.is_empty()){return Err(invalid("source EOF before recorded outputs released"))}
        exhausted(self.peers.get_mut(&start).ok_or_else(||invalid("unknown source EOF"))?)?;
        if self.closed.len()==self.peers.len(){if !self.finalized{return Err(invalid("case EOF without explicit application finish"))}self.applications.finish()?;}
        Ok(())
    }

    fn cut(&self,start:u64,mut position:u64)->io::Result<u64>{
        for _ in 0..{if self.facts.contains(&(start,position)){position-=1;continue}
            if !self.recording.immutable.get(&start).is_some_and(|facts|facts.contains(&position)){break}
            if !self.supplied{return Err(invalid("immutable frontier before actual SystemValues delivery"))}position-=1;
        }Ok(position)
    }
    /// A window's frontier as this replay's sources stand: a registered business source it lacks had not started there in the
    /// recording (a replay's helper, the peer, starts sooner than the recording's process), so it had nothing, as `Recording::caps`.
    fn sources(&self,frontier:&[Frontier])->Vec<Frontier>{
        let mut cuts=frontier.to_vec();
        cuts.extend(self.epochs.keys().filter(|&&start|Some(start)!=self.recording.recorder&&!frontier.iter().any(|cut|cut.start==start))
            .map(|&start|Frontier{start,received:0,admitted:0,applied:0,active:BTreeSet::new()}));
        cuts.sort_by_key(|cut|cut.start);cuts
    }
    fn project(&self,cuts:&[Frontier])->io::Result<Vec<Frontier>>{cuts.iter().map(|cut|Ok(Frontier{received:self.cut(cut.start,cut.received)?,..cut.clone()})).collect()}

    // A successful Step owns earlier ordinary work. Only admitted result ACKs may cross its check start;
    // notifications and application edges still use the captured input boundary (upstream eventually/Step).
    fn difference(actual:&[Frontier],expected:&[Frontier])->String {
                let at=(0..actual.len().max(expected.len())).find(|&at|actual.get(at)!=expected.get(at));
                match at.and_then(|at|actual.get(at).zip(expected.get(at))){
                    Some((a,b))=>format!("source {} expected {}; received {} expected {}; admitted {} expected {}; applied {} expected {}; active {} expected {}",a.start,b.start,a.received,b.received,a.admitted,b.admitted,a.applied,b.applied,a.active.len(),b.active.len()),
                    None=>format!("sources {:?} expected {:?}; first actual {:?} expected {:?}",actual.iter().take(8).map(|cut|cut.start).collect::<Vec<_>>(),expected.iter().take(8).map(|cut|cut.start).collect::<Vec<_>>(),at.and_then(|at|actual.get(at)).map(|cut|(cut.start,cut.received,cut.admitted,cut.active.len())),at.and_then(|at|expected.get(at)).map(|cut|(cut.start,cut.received,cut.admitted,cut.active.len()))),
                }
            }

    fn before(&self,actual:&[Frontier],expected:&[Frontier])->bool {
        actual.iter().zip(expected).all(|(a,b)|a.received<=b.received&&a.applied==b.applied&&a.active==b.active&&
            (a.received..b.received).all(|position|{
                let Some((&at,_))=self.recording.outputs.get(&a.start).and_then(|outputs|outputs.iter().find(|(_,at)|**at==position+1))else{return false};
                self.peers.get(&a.start).is_some_and(|peer|matches!(&peer.frames[at].envelope,Some(Envelope::Result(reply)) if peer.calls.contains_key(&(reply.route,reply.call))||self.facts.contains(&(a.start,position+1))))
            }))
    }

    // Background calls can be admitted before or during the predicate instead of just before its Step.
    // The Step owns those calls; the recorded receive/application cut still controls their effects.
    fn snapshots(&self,actual:View<'_>,name:&str,expected:&[Frontier],_step:(u64,u64))->io::Result<Vec<Frontier>>{
            let cuts=actual.get(name).and_then(View::array).ok_or_else(||invalid("check missing actual frontier"))?.map(Frontier::read).collect::<io::Result<Vec<_>>>()?;
            let mut expected=expected.to_vec();let mut born=BTreeSet::new();
            if name=="before"&&let Some(window)=self.windows.get(self.window){
                for cut in &cuts{
                    if expected.iter().any(|expected|expected.start==cut.start){continue}
                    let captured=self.sources(&window.after).into_iter().find(|after|after.start==cut.start&&self.epochs.contains_key(&cut.start)&&!window.before.iter().any(|before|before.start==cut.start)).ok_or_else(||invalid("check before has a foreign source"))?;
                    if cut.received!=0||cut.applied!=0||!cut.active.is_empty(){return Err(invalid("check source existed after its captured birth"))}
                    born.insert(cut.start);expected.push(captured);
                }
                expected.sort_by_key(|cut|cut.start);
            }
            if cuts.len()!=expected.len(){return Err(invalid(format!("check {} source coverage differs: {}; registered {:?}",name,Self::difference(&cuts,&expected),self.epochs.iter().filter(|(start,_)|Some(**start)!=self.recording.recorder).take(8).collect::<Vec<_>>()))) }
            cuts.into_iter().zip(&expected).map(|(cut,expected)|{
                if cut.start!=expected.start{return Err(invalid(format!("check {} source order differs: {}",name,Self::difference(std::slice::from_ref(&cut),std::slice::from_ref(expected))))) }
                let admissions=self.admitted.get(&cut.start);
                if cut.admitted!=0&&!admissions.is_some_and(|calls|calls.contains_key(&cut.admitted)){return Err(invalid("unknown actual admission frontier"))}
                let cut=Frontier{received:self.cut(cut.start,self.applications.receipts.prefix(cut.start,cut.received)?)?,admitted:expected.admitted,..cut};
                Ok((!born.contains(&cut.start)).then_some(cut))
            }).filter_map(|cut|cut.transpose()).collect()
    }

    fn owns(&self,start:u64,call:u64,marker:(u64,u64))->bool {
        self.peers.get(&start).is_some_and(|peer|{
            peer.calls.get(&(0,marker.1)).copied()==Some(call)||
            (matches!(peer.held.first(),Some(Envelope::Call(step))if step.route==0&&step.call==call&&super::system(step)&&step.command==messages::api::commands::SystemStep::ID)&&
             peer.frames.iter().find(|frame|frame.read&&!frame.done&&matches!(&frame.envelope,Some(Envelope::Call(step))if super::system(step)&&step.command==messages::api::commands::SystemStep::ID))
                .is_some_and(|frame|matches!(&frame.envelope,Some(Envelope::Call(step))if step.route==0&&step.call==marker.1)))
        })
    }

    fn touched(&mut self,mut token:Token,begin:bool)->io::Result<()> {
        for attempt in self.attempts.values_mut(){
            if !begin&&attempt.prior.contains(&token){continue}
            if !attempt.run.contains(&token){attempt.run.push(token.clone());}
        }
        Ok(())
    }

    fn check(&mut self,params:&SystemCallParams)->io::Result<()> {
        let input=value::view(params.value.as_ref().ok_or_else(||invalid("check missing invocation"))?);
        let (owner,name)=self.invocation(input)?;
        let window=self.windows.get(self.window).ok_or_else(||invalid("extra successful application check"))?;
        if window.owner!=owner||window.name!=name||!self.reserved.contains(&owner){return Err(invalid("successful check does not own current window"))}
        let marker=input.get("marker").ok_or_else(||invalid("check missing marker"))?;
        let start=number(marker,"start")?;let call=number(marker,"call")?;
        // Peer has validated its first held Step; it matches only after earlier ordinary work completes.
        // Recognizing that admitted owner does not complete the Step or release its reply.
        let owns=self.owns(start,call,window.marker);
        if start!=window.marker.0||!owns{return Err(invalid("check marker does not name its admitted step"))}
        let actual=value::view(params.result.as_ref().ok_or_else(||invalid("check missing actual snapshot"))?);
        let sources=self.sources(&window.after);
        let after=self.snapshots(actual,"after",&sources,window.marker)?;
        let run=actual.get("applications").and_then(View::array).ok_or_else(||invalid("check missing actual application run"))?.map(|value|{
            let mut token=self.normalized(Token::read(value)?)?;token.source=self.applications.receipts.recorded(token.source)?;Ok(token)
        }).collect::<io::Result<Vec<_>>>()?;
        let last=self.project(&sources)?;
        let attempt=self.attempts.get(&owner).ok_or_else(||invalid("successful check has no actual attempt"))?;
        let raw_before=actual.get("before").and_then(View::array).ok_or_else(||invalid("check missing actual before"))?.map(Frontier::read).collect::<io::Result<Vec<_>>>()?;
        if raw_before!=attempt.before{return Err(invalid("check changed its actual attempt snapshot"))}
        if run!=attempt.run{return Err(invalid("check changed its actual current callback run"))}
        for cut in &after{
            let begun=self.applications.started.iter().filter(|token|token.source.start==cut.start).map(|token|token.ordinal).max().unwrap_or(0);
            if cut.applied!=begun{return Err(invalid("check changed its genuine current callback highwater"))}
        }
        if !self.applications.drained(){return Err(invalid("successful check has accepted current callback still running"))}

        if after.iter().zip(&last).any(|(actual,last)|actual.received!=last.received||!actual.active.is_empty()){
            return Err(invalid("successful check did not drain its exact input boundary"))
        }
        // The current implementation's private callback run is diagnostic, not an old implementation obligation.
        self.attempts.remove(&owner);self.checked.insert(owner);Ok(())
    }

    fn progress(&mut self)->io::Result<Vec<(u64,Envelope)>> {
        if let Some(window)=self.windows.get(self.window){
            let canceled=self.wakes.iter().any(|((owner,_),wake)|owner==&window.owner&&matches!(wake,Wake::Cancelled));
            for ((owner,_),wake) in &self.wakes{
                let Wake::Waiting(call)=wake else{continue};if owner!=&window.owner||canceled{continue}
                let params=super::io(call).ok_or_else(||invalid("pending check wake has no invocation"))?;
                let view=value::view(params.value.as_ref().ok_or_else(||invalid("pending check wake has no marker"))?);
                let marker=view.get("marker").ok_or_else(||invalid("pending check wake missing marker"))?;
                let number=number(marker,"call")?;
                if self.owns(window.marker.0,number,window.marker){self.opened.insert(owner.clone());}
                else if self.peers.get(&window.marker.0).is_some_and(|peer|peer.calls.contains_key(&(0,window.marker.1))||matches!(peer.held.first(),Some(Envelope::Call(step))if step.route==0&&super::system(step)&&step.command==messages::api::commands::SystemStep::ID)){
                    return Err(invalid("check wake marker differs from its admitted Step"))
                }
            }
        }
        let limit=if let Some(window)=self.windows.get(self.window){
            let frontier=if self.opened.contains(&window.owner){&window.after}else{&window.before};
            if self.opened.contains(&window.owner){self.caps=self.recording.caps(frontier);}
            self.applications.edges.len()
        }else{self.caps.clear();self.applications.edges.len()};
        // A candidate may shrink past skipped obsolete edges, but never past another window's required work.
        if limit<self.applications.limit&&self.applications.strict.as_ref().is_some_and(|strict|strict.range(limit..self.applications.limit).next().is_some()){
            return Err(invalid("window narrowing crossed required future callbacks"))
        }
        let ready=self.applications.allow(limit.max(self.applications.limit))?;let mut output=self.answers(ready)?;
        output.extend(self.release()?);Ok(output)
    }

    fn answers(&self, ready: Vec<(u64, EnvelopeCall, Token)>) -> io::Result<Vec<(u64, Envelope)>> {
        ready.into_iter().map(|(start, call, mut token)| {
            let (live, _) = self.epochs.get(&token.source.start).ok_or_else(|| invalid("application source ended before permit"))?;
            token.scope.epoch = *live;
            if token.scope.object != 0 {
                let peer = self.peers.get(&token.source.start).unwrap();
                let object = u32::try_from(token.scope.object).map_err(|_| invalid("invalid recorded object"))?;
                token.scope.object = u64::from(*peer.objects.get(&object).ok_or_else(|| invalid("application object pairing ended"))?);
            }
            let value = messages::api::SystemCall { result: Some(token.value()), ..Default::default() };
            Ok((start, result(&call, value.encoded())))
        }).collect()
    }

    /// Input `position` of source `start` counts as received: emitted, a fact, or a recorded keyed result the peer never
    /// sends itself whose run's answers the app has all taken.
    pub(super) fn received(&self, start: u64, position: u64) -> bool {
        let queue = self.queued.get(&start);
        self.applications.receipts.native.get(&start).is_some_and(|(emitted,_)|emitted.contains(&position))||self.facts.contains(&(start,position))||self.supplied&&self.recording.immutable.get(&start).is_some_and(|facts|facts.contains(&position))||(||{
            let peer=&self.peers[&start];let Some(&index)=self.inputs.get(&Source{start,received:position})else{return false};
            let frame=&peer.frames[index];let Some(Envelope::Result(reply))=&frame.envelope else{return false};
            frame.done&&!peer.sent.iter().any(|(at,_)|*at==index)&&peer.members.iter().any(|(route,numbers,live)|*route==reply.route&&numbers.contains(&reply.call)&&!live.is_empty()&&live.iter().all(|call|peer.completed.contains(&(*route,*call))&&!queue.is_some_and(|queue|queue.iter().any(|(envelope,_)|matches!(envelope,Envelope::Result(reply)if reply.route==*route&&reply.call==*call)))))
        })()
    }

    pub(super) fn release(&mut self) -> io::Result<Vec<(u64, Envelope)>> {
        let mut output = Vec::new();
        for start in self.queued.keys().copied().collect::<Vec<_>>() {
            let action_cap=(Some(start)!=self.recording.recorder).then(||self.actions.cap(start)).flatten();
            let resume_cap=(Some(start)!=self.recording.recorder).then(||self.resumes.values().map(|cuts|cuts.iter().find(|cut|cut.start==start).map_or(0,|cut|cut.received)).min()).flatten();
            let queue=self.queued.get_mut(&start).unwrap();
            if queue.is_empty(){continue}
            if let Some(window)=self.windows.get(self.window)&&window.marker.0==start&&self.checked.contains(&window.owner)&&let Some(live)=self.peers[&start].calls.get(&(0,window.marker.1)) {
                if let Some(at)=queue.iter().position(|(envelope,_)|matches!(envelope,Envelope::Result(reply)if reply.route==0&&reply.call==*live&&matches!(&reply.outcome,Outcome::Ok(bytes)if bytes.is_empty()))){
                    let(envelope,_)=queue.remove(at).unwrap();output.push((start,envelope));
                }
            }
            if !self.epochs.contains_key(&start){
                // Only explicit replay-only answers may precede source registration; captured outputs retain order.
                for _ in 0..{let Some(at)=queue.iter().position(|(envelope,recorded)|recorded.is_none()&&matches!(envelope,Envelope::Result(_)))else{break};
                    let(envelope,received)=queue.remove(at).unwrap();self.applications.receipts.emitted(start,received);output.push((start,envelope));
                }continue
            }
            for _ in 0.. {
                let mut prefix=self.applications.receipts.native.get(&start).map_or(0,|(_,prefix)|*prefix);
                for _ in 0.. { if !self.received(start,prefix+1){break} prefix+=1; }
                self.applications.receipts.native.entry(start).or_default().1=prefix;
                let queue=&self.queued[&start];
                let virtuals=queue.iter().position(|(_,received)|received.is_none());
                let Some(at)=queue.iter().enumerate().position(|(index,(envelope,received))|{
                    if received.is_none()&&virtuals!=Some(index){return false}
                    if let Envelope::Result(reply)=envelope&&self.windows.iter().any(|window|window.marker.0==start&&!self.checked.contains(&window.owner)&&self.peers.get(&start).and_then(|peer|peer.calls.get(&(reply.route,window.marker.1))).copied()==Some(reply.call)){return false}
                    received.is_none_or(|at|at<=prefix+1&&!self.caps.get(&start).is_some_and(|cap|at>*cap)&&!action_cap.is_some_and(|cap|at>cap)&&!resume_cap.is_some_and(|cap|at>cap))
                })else{break};
                let (envelope, received) = self.queued.get_mut(&start).unwrap().remove(at).unwrap();
                if let Envelope::Result(reply)=&envelope {self.peers.get_mut(&start).unwrap().completed.insert((reply.route,reply.call));}
                self.applications.receipts.emitted(start, received);output.push((start, envelope));
            }
        }
        let ready = self.applications.allow(self.applications.limit)?;
        output.extend(self.answers(ready)?);
        if let Some(window)=self.windows.get(self.window)&&self.opened.contains(&window.owner)&&!self.wakes.iter().any(|((owner,_),wake)|owner==&window.owner&&matches!(wake,Wake::Cancelled))&&self.applications.drained()&&window.after.iter().all(|cut|self.epochs.contains_key(&cut.start)){
            let after=self.sources(&window.after);
            // A native keyed unit result can already have completed as a virtual ACK. Settle only the
            // exact reached terminal command inside this window, after its actual ACK left the queue.
            for cut in &after {
                if self.closed.contains(&cut.start)||!matches!(self.wakes.get(&(window.owner.clone(),cut.start)),Some(Wake::Waiting(_))){continue}
                let peer=&self.peers[&cut.start];
                let completed=peer.runs.iter().filter_map(|(key,run)|{
                    if messages::api::Command::report(run.sent.part,run.sent.command)||run.number>cut.admitted||!peer.reached(key)||!peer.completed.contains(&(run.sent.route,run.sent.call))||self.queued.get(&cut.start).is_some_and(|queue|queue.iter().any(|(envelope,_)|matches!(envelope,Envelope::Result(reply)if reply.route==run.sent.route&&reply.call==run.sent.call))){return None}
                    let at=*peer.results.get(&(run.sent.route,run.number))?;
                    let Some(Envelope::Result(reply))=&peer.frames[at].envelope else{return None};
                    if !matches!(&reply.outcome,Outcome::Ok(bytes)if bytes.is_empty())||run.outcome.as_ref()!=Some(&reply.outcome){return None}
                    let receipt=*self.recording.outputs.get(&cut.start)?.get(&at)?;
                    (receipt<=cut.received).then_some((key.clone(),receipt))
                }).collect::<Vec<_>>();
                for(key,receipt)in completed{self.peers.get_mut(&cut.start).unwrap().settle(&key)?;self.facts.insert((cut.start,receipt));}
            }
            let mut ready=Vec::new();
            for cut in &after{
                let slots=self.applications.receipts.slots.get(&cut.start).map(Vec::as_slice).unwrap_or(&[]);
                let emitted=slots.iter().flatten().last().copied().unwrap_or(0);
                if self.cut(cut.start,emitted)?<self.cut(cut.start,cut.received)?{continue}
                if let Some(Wake::Waiting(call))=self.wakes.get(&(window.owner.clone(),cut.start)){
                    let params=super::io(call).ok_or_else(||invalid("pending check wake has no invocation"))?;
                    let view=value::view(params.value.as_ref().ok_or_else(||invalid("pending check wake has no marker"))?);
                    let marker=view.get("marker").ok_or_else(||invalid("pending check wake missing marker"))?;
                    if self.owns(window.marker.0,number(marker,"call")?,window.marker){ready.push((cut.start,call.clone()));}
                }
            }
            for (source,call) in ready{self.wakes.insert((window.owner.clone(),source),Wake::Complete);output.push((source,result(&call,messages::api::SystemCall::default().encoded())));}
        }
        let ready=self.resuming.keys().filter(|key|self.continued(&self.resumes[*key])).cloned().collect::<Vec<_>>();
        for key in ready {
            let(start,call)=self.resuming.remove(&key).unwrap();self.resumed.insert(key);
            output.push((start,result(&call,messages::api::SystemCall::default().encoded())));
        }
        Ok(output)
    }

    /// Receipt counters alone do not describe a cancelled task: it must first have admitted every recorded call
    /// at the continuation cut. This checks existing Peer matches, never manufactures or skips an admission; a recorded
    /// call the replay never waits for (`optional`: a state report the app did not send) holds it no more than `first`.
    pub(super) fn continued(&self,cuts:&[Frontier])->bool {
        cuts.iter().all(|cut|self.epochs.contains_key(&cut.start)&&
            (1..=cut.received).all(|position|self.received(cut.start,position))&&{
            let peer=&self.peers[&cut.start];
            peer.frames.iter().enumerate().filter(|(_,frame)|frame.read&&matches!(&frame.envelope,Some(Envelope::Call(call))if !super::system(call)&&call.call<=cut.admitted))
                .all(|(index,frame)|frame.done||peer.optional(index))})
    }
}

#[derive(Clone)]
struct Failure{kind:io::ErrorKind,message:String}
impl Failure{fn error(&self)->io::Error{io::Error::new(self.kind,self.message.clone())}}
enum Message { Input(io::Result<Vec<u8>>), Output(Envelope), End, Failed(Failure) }
struct Shared { case: Case, connections: BTreeMap<u64, std::sync::mpsc::Sender<Message>>, ended:BTreeSet<u64> }
impl Shared {
    fn deliver(&mut self, outputs: Vec<(u64, Envelope)>) -> io::Result<()> {
        for (start,envelope) in outputs{
            if self.ended.contains(&start){return Err(invalid("application envelope after observed EOF"))}
            self.connections.get(&start).ok_or_else(||invalid("application output on a source not started"))?
                .send(Message::Output(envelope)).map_err(|_|invalid("application output on a closed source"))?;
        }
        for start in &self.case.recording.observed {
            if self.case.peers.get(start).is_some_and(|peer|peer.ended)
                && self.case.queued.get(start).is_none_or(|queue|queue.is_empty())
                && self.connections.contains_key(start) && self.ended.insert(*start) {
                self.connections[start].send(Message::End).map_err(|_|invalid("observed EOF on closed source"))?;
            }
        }
        Ok(())
    }
}
type Owner=std::sync::Arc<std::sync::Mutex<Shared>>;
type Registry=std::sync::Mutex<BTreeMap<std::path::PathBuf,Result<Owner,Failure>>>;
static CASES:std::sync::OnceLock<Registry>=std::sync::OnceLock::new();
pub struct Session{shared:Owner,folder:std::path::PathBuf}
pub fn session(folder:&std::path::Path,pure:fn(&messages::api::Command)->Option<Outcome>)->io::Result<Option<Session>>{
    let mut registry=CASES.get_or_init(Default::default).lock().unwrap();
    let shared=match registry.get(folder){Some(Ok(shared))=>shared.clone(),Some(Err(failure))=>return Err(failure.error()),None=>{
        let Some(case)=Case::open(folder,pure)?else{return Ok(None)};
        let shared=std::sync::Arc::new(std::sync::Mutex::new(Shared{case,connections:BTreeMap::new(),ended:BTreeSet::new()}));
        registry.insert(folder.into(),Ok(shared.clone()));shared
    }};Ok(Some(Session{shared,folder:folder.into()}))
}

/// The linked Entry owns shutdown of its actual transport on error; normal EOF joins the completed reader here.
/// The registry keeps one case across sequential helper gaps and retires it only after explicit finish and every EOF.
pub fn serve(session:Session,start:usize,mut input:impl io::Read+Send+'static,mut output:impl io::Write,mut output_eof:Option<Box<dyn FnOnce()->io::Result<()>+Send>>)->io::Result<()>{
    let start=u64::try_from(start).map_err(|_|invalid("helper start overflow"))?;
    let shared=session.shared;let folder=session.folder;
    let(send,received)=std::sync::mpsc::channel();
    let run=(||->io::Result<()>{
        {
            let mut owner=shared.lock().unwrap();
            if owner.connections.contains_key(&start)||owner.case.closed.contains(&start){return Err(invalid("helper source started twice"))}
            owner.connections.insert(start,send.clone());let outputs=owner.case.start(start)?;owner.deliver(outputs)?;
        }
        let reader=std::thread::spawn(move||{
            let mut bytes=vec![0;1<<16];
            for _ in 0..{
                let result=match input.read(&mut bytes){Err(error)if error.kind()==io::ErrorKind::Interrupted=>continue,result=>result};
                let ended=matches!(result,Ok(0)|Err(_));
                if send.send(Message::Input(result.map(|n|bytes[..n].to_vec()))).is_err()||ended{break}
            }
        });
        let mut buffer=Vec::new();let mut waiting=BTreeSet::new();let mut eof=false;
        for _ in 0..{
            let message=if eof{
                match received.try_recv(){Ok(message)=>message,Err(std::sync::mpsc::TryRecvError::Empty|std::sync::mpsc::TryRecvError::Disconnected)=>break}
            }else{match received.recv_timeout(super::STALL){
                Ok(message)=>message,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)if waiting.is_empty()=>continue,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)=>return Err(shared.lock().unwrap().case.error(start,"waiting",io::Error::new(io::ErrorKind::TimedOut,"application coordinator stalled on an admitted request"))),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected)=>return Err(invalid("application transport ended without EOF")),
            }};
            match message{
                Message::Input(bytes)=>{
                    let bytes=bytes?;if bytes.is_empty(){eof=true;continue}
                    buffer.extend(bytes);
                    for envelope in super::Peer::envelopes(&mut buffer)?{
                        match &envelope{Envelope::Call(call)=>{waiting.insert((call.route,call.call));},Envelope::Cancel(call)=>{waiting.remove(&(call.route,call.call));},_=>{}}
                        let mut owner=shared.lock().unwrap();let outputs=owner.case.send(start,envelope)?;owner.deliver(outputs)?;
                    }
                }
                Message::Output(envelope)=>{
                    if let Envelope::Result(result)=&envelope{waiting.remove(&(result.route,result.call));}
                    let mut bytes=Vec::new();messages::wire::sized(&mut bytes,|out|envelope.write(out));output.write_all(&bytes)?;output.flush()?;
                }
                Message::End=>{output.flush()?;output_eof.take().ok_or_else(||invalid("observed EOF needs transport half-close"))?()?;},
                Message::Failed(failure)=>return Err(failure.error()),
            }
        }
        reader.join().map_err(|_|invalid("application input reader panicked"))?;
        let mut owner=shared.lock().unwrap();
        // Role2 matches app attempts, including an actual failed/partial OS write. Only the exact recorded calls
        // left unanswered at this independently observed EOF may become LinkError.lost in the app.
        let lost=if owner.case.recording.observed.contains(&start){
            let peer=&owner.case.peers[&start];
            peer.calls.iter().filter(|(recorded,_)|!peer.results.contains_key(recorded)&&!peer.frames.iter().any(|frame|matches!(&frame.envelope,Some(Envelope::Cancel(cancel))if (cancel.route,cancel.call)==**recorded)))
                .map(|((route,_),call)|(*route,*call)).collect()
        }else{BTreeSet::new()};
        if !buffer.is_empty()||waiting!=lost{return Err(invalid("source EOF differs from its recorded unanswered attempts"))}
        owner.case.close(start).map_err(|error|owner.case.error(start,"EOF",error))?;owner.connections.remove(&start);Ok(())
    })();
    let mut registry=CASES.get_or_init(Default::default).lock().unwrap();
    if let Err(error)=&run{
        let failure=Failure{kind:error.kind(),message:error.to_string()};let mut owner=shared.lock().unwrap();
        for receiver in owner.connections.values(){let _=receiver.send(Message::Failed(failure.clone()));}
        owner.connections.clear();registry.insert(folder,Err(failure));
    }else{let owner=shared.lock().unwrap();if owner.case.closed.len()==owner.case.peers.len(){registry.remove(&folder);}}
    run
}
impl Applications {
    pub fn new(edges: Vec<Edge>) -> io::Result<Self> {
        let (mut active, mut seen, mut aliases, mut tokens) = (BTreeSet::new(), BTreeSet::new(), BTreeMap::new(), BTreeMap::<_, Vec<_>>::new());
        for edge in &edges {
            match edge {
                Edge::Begin { token, coalesced } => {
                    if token.ordinal == 0 || !seen.insert(token.clone()) || !active.insert(token.clone()) { return Err(invalid("duplicate application begin")) }
                    tokens.entry((token.scope.clone(), token.source)).or_default().push(token.clone());
                    for old in coalesced {
                        if old.scope != token.scope || old.source.start != token.source.start || old.source.received >= token.source.received ||
                            aliases.insert((old.scope.clone(), old.source), token.clone()).is_some() { return Err(invalid("invalid scoped coalescing fact")) }
                    }
                }
                Edge::End(token) => if !active.remove(token) { return Err(invalid("application end without begin")) },
            }
        }
        if !active.is_empty() || aliases.keys().any(|key| tokens.contains_key(key)) { return Err(invalid("unfinished or contradictory application recording")) }
        Ok(Self { edges, at: 0, limit: 0, aliases, tokens, pending: BTreeMap::new(), accepted: BTreeMap::new(),
            completed: BTreeSet::new(), started:BTreeSet::new(),owners:BTreeMap::new(),closed: BTreeSet::new(), canceled: BTreeSet::new(), ordered: true, strict:None, receipts: Receipts::default() })
    }

    /// Application records outside successful check windows validate ownership/coalescing, without imposing an
    /// unobserved global order or requiring obsolete intermediate state to be applied.
    pub fn unconstrained(&mut self) { self.ordered = false; }

    pub fn allow(&mut self, limit: usize) -> io::Result<Vec<(u64, EnvelopeCall, Token)>> {
        if limit < self.limit || limit > self.edges.len() { return Err(invalid("application window moved backwards or past its recording")) }
        self.limit = limit; self.drain()
    }

    pub fn begin(&mut self, helper: u64, call: EnvelopeCall, mut live: Token) -> io::Result<Vec<(u64, EnvelopeCall, Token)>> {
        if self.closed.contains(&helper) { return Err(invalid("application admission after source close")) }
        let recorded = self.receipts.recorded(live.source)?;
        let key = (live.scope.clone(), recorded);
        // Object/epoch pairing is supplied by the owning Peer before this typed boundary. A matching receipt on
        // another consumer never selects this queue's coalesced token.
        let token = self.aliases.get(&key).cloned().or_else(|| self.tokens.get(&key)?.iter()
            .find(|token| !self.pending.contains_key(*token) && !self.accepted.contains_key(*token) && !self.canceled.contains(*token)).cloned())
            .ok_or_else(|| invalid(format!("unrecorded application consumer/input: consumer {} source {} receipt {} ordinal {} epoch {} route {} object {}",live.scope.consumer.chars().take(128).collect::<String>(),live.source.start,live.source.received,live.ordinal,live.scope.epoch,live.scope.route,live.scope.object)))?;
        if self.pending.contains_key(&token) || self.accepted.contains_key(&token) || self.canceled.contains(&token) { return Err(invalid("duplicate or canceled application admission")) }
        live.ordinal = token.ordinal;
        self.pending.insert(token, (helper, call, live)); self.drain()
    }

    pub fn end(&mut self, live: Token) -> io::Result<Vec<(u64, EnvelopeCall, Token)>> {
        let token = self.accepted.iter().find_map(|(recorded, accepted)| (*accepted == live).then_some(recorded.clone()))
            .ok_or_else(|| invalid("completion without an exact permitted application"))?;
        if !self.started.contains(&token){return Err(invalid("application completed before actual start"))}
        if !self.completed.insert(token) { return Err(invalid("duplicate application completion")) }
        self.drain()
    }

    fn drain(&mut self) -> io::Result<Vec<(u64, EnvelopeCall, Token)>> {
        let mut ready = Vec::new();
        if !self.ordered {
            let allowed = self.pending.keys().filter_map(|token| self.receipts.live(token.source).map(|source| (token.clone(), source))).collect::<Vec<_>>();
            for (token, source) in allowed {
                let (helper, call, mut live) = self.pending.remove(&token).unwrap();
                live.source = source;self.owners.insert(token.clone(),(helper,call.route,call.call)); self.accepted.insert(token, live.clone()); ready.push((helper, call, live));
            }
            return Ok(ready)
        }
        if let Some(strict)=&self.strict{
            let free=self.pending.keys().filter(|token|self.edges.iter().enumerate().find(|(_,edge)|matches!(edge,Edge::Begin{token:t,..}if t==*token)).is_some_and(|(at,_)|at<self.limit&&!strict.contains(&at)))
                .filter_map(|token|self.receipts.live(token.source).map(|source|(token.clone(),source))).collect::<Vec<_>>();
            for (token,source) in free{let(helper,call,mut live)=self.pending.remove(&token).unwrap();live.source=source;self.owners.insert(token.clone(),(helper,call.route,call.call));self.accepted.insert(token,live.clone());ready.push((helper,call,live));}
        }
        for _ in self.at..self.limit {
            if self.strict.as_ref().is_some_and(|strict|!strict.contains(&self.at)){self.at+=1;continue}
            match &self.edges[self.at] {
                Edge::Begin { token, .. } => {
                    if self.started.contains(token){self.at+=1;continue}
                    if self.accepted.contains_key(token){break}
                    let Some(source) = self.receipts.live(token.source) else { break };
                    let Some((helper, call, mut live)) = self.pending.remove(token) else { break };
                    live.source = source;self.owners.insert(token.clone(),(helper,call.route,call.call)); self.accepted.insert(token.clone(), live.clone()); ready.push((helper, call, live));break
                }
                Edge::End(token) => if !self.completed.contains(token) { break },
            }
            self.at += 1;
        }
        Ok(ready)
    }

    /// Close cancels only unpermitted admission. Already accepted mutations retain ownership until their exact end.
    pub fn close(&mut self, helper: u64) -> Vec<EnvelopeCall> {
        self.closed.insert(helper);
        let reserved=self.owners.iter().filter(|(token,(owner,_,_))|*owner==helper&&!self.started.contains(*token)).map(|(token,_)|token.clone()).collect::<Vec<_>>();
        for token in reserved{self.accepted.remove(&token);self.owners.remove(&token);self.canceled.insert(token);}
        let keys = self.pending.iter().filter_map(|(token, (owner, _, _))| (*owner == helper).then_some(token.clone())).collect::<Vec<_>>();
        keys.into_iter().map(|key| { self.canceled.insert(key.clone()); self.pending.remove(&key).unwrap().1 }).collect()
    }
    pub fn cancel(&mut self, helper: u64, route: u64, call: u64) -> bool {
        let key = self.pending.iter().find_map(|(token, (source, pending, _))| (*source == helper && pending.route == route && pending.call == call).then_some(token.clone()));
        let key=key.or_else(||self.owners.iter().find_map(|(token,owner)|(*owner==(helper,route,call)&&!self.started.contains(token)).then_some(token.clone())));
        let Some(key) = key else { return false };
        self.pending.remove(&key);self.accepted.remove(&key);self.owners.remove(&key);self.canceled.insert(key);true
    }
    pub fn drained(&self) -> bool { self.accepted.keys().all(|token| self.completed.contains(token)) }
    pub fn finish(&self) -> io::Result<()> {
        if (self.ordered && self.at != self.edges.len()) || !self.pending.is_empty() || !self.drained() { return Err(invalid("unfinished application capture")) }
        Ok(())
    }
}

}
