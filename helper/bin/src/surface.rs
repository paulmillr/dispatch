//! The app's surface (spec "How protocol works?", "helper interfaces"): the link's envelopes (messages::api: call,
//! cancel, result, notify, each with its route), over standard input and output (`dispatch-helper local`), the C entry
//! below over a socket pair (the app linking the helper), or our UDP protocol (`dispatch-helper udp`, udp.rs): the same
//! loop each way (`Link`). A call on route 0 goes to its
//! part by its part id (parts.rs), one on a host's route to the part serving that route (ssh: the host's `local`);
//! results and notifications go back. A part this helper does not serve is answered `Unsupported`.
//!
//! The framing on a byte stream (`Pipe`, both ways, both ends): envelopes back to back, each its length (a varint) and
//! `Envelope::write`'s bytes; a length or an envelope that does not read breaks the link. Over UDP, udp.rs's lanes.
use crate::parts::{self, Part};
use crate::ssh::{Lease, Provider};
use messages::api::{Call, Envelope, EnvelopeResult, Notify, Outcome, commands};
use messages::wire::Cursor;
use std::collections::VecDeque;
use crate::udp::pace::Pace;
use std::os::fd::{AsFd, RawFd};
use std::{
    ffi::c_void,
    fs::File,
    io::{self, Read},
    os::{fd::{AsRawFd, OwnedFd}, unix::net::UnixStream},
    thread::JoinHandle,
};

/// The largest envelope either end reads or writes; a peer never raises it. Upstream's frame limit (2dc162c9
/// Dispatch/Helper/HelperWire.swift `limit`), kept until the parts' api declares a bound
/// on every leaf and codegen derives the largest legitimate envelope from them (FIXME port-link-2 report).
pub const LIMIT: u64 = 12_000_013;

/// Per-link bounds, above what the apps keep. Other helpers enforce their own link's bounds. `pending` bounds the
/// app's calls on route 0; each host route has its own `route` (its calls and this helper's own on it), so a host that
/// does not answer fills only its own.
struct Limits { pending: usize, objects: usize, route: usize }
impl Default for Limits {
    fn default() -> Self { Self { pending: 16_384, objects: 8_192, route: 4_096 } }
}

/// How long (ms) a host that goes on talking has to answer one of this helper's own calls on its route (a recovery, a
/// history read: a correct helper answers at once); past it, the route ends (relay.rs `Table::overdue`).
pub(crate) const OWN_CALL: u64 = 120_000;

/// Whether `envelope`, framed, is within `limit` bytes (a link's: `Peer::limit`); its payload's size first, framed only
/// when that is near the limit.
fn fits(envelope: &Envelope, limit: u64) -> bool {
    let payload = match envelope {
        Envelope::Notify(n) => n.data.len(),
        Envelope::Result(EnvelopeResult { outcome: Outcome::Ok(bytes), .. }) => bytes.len(),
        Envelope::Result(EnvelopeResult { outcome: Outcome::Error(why), .. }) => why.len(),
        Envelope::Call(c) => c.params.len(),
        _ => 0,
    };
    if (payload as u64).saturating_add(64) <= limit { return true }
    let mut bytes = Vec::new();
    messages::wire::sized(&mut bytes, |out| envelope.write(out));
    bytes.len() as u64 <= limit
}

/// The whole envelopes at `buffer`'s start, taken from it (the rest is an envelope cut, kept for the next read); an
/// error when a length or an envelope does not read. A length is cut while fewer bytes are there than its first byte
/// says it takes (the protocol's varint, messages README "Wire"); whole and still not read (not its shortest form), it
/// is broken, never one to wait for. A declared length past `LIMIT` is broken too, before its body is buffered.
pub fn envelopes(buffer: &mut Vec<u8>) -> io::Result<Vec<Envelope>> {
    bounded(buffer, LIMIT)
}

/// What a test's peer takes from a link: its envelopes, the link's own heartbeats aside (link control, spec "helper interfaces").
#[cfg(test)]
pub(crate) fn exchange(buffer: &mut Vec<u8>) -> io::Result<Vec<Envelope>> {
    Ok(envelopes(buffer)?.into_iter().filter(|e| !matches!(e, Envelope::Notify(n) if (n.part, n.notify) == RECEIVED)).collect())
}

/// `envelopes` with a declared length past `limit` broken (a link's: `Peer::limit`).
pub fn bounded(buffer: &mut Vec<u8>, limit: u64) -> io::Result<Vec<Envelope>> {
    let broken = || io::Error::new(io::ErrorKind::InvalidData, "the link's envelopes do not read");
    let mut c = Cursor::new(buffer);
    let (mut envelopes, mut at) = (Vec::new(), 0);
    for _ in 0.. {
        let Some(&first) = buffer.get(at) else { break };
        if c.left() < if first < 0x80 { 1 } else { 2 + usize::from(first >> 4 & 7) } {
            break;
        }
        let size = c.varint().filter(|size| *size <= limit).ok_or_else(broken)?;
        let Some(bytes) = usize::try_from(size).ok().and_then(|size| c.take(size)) else { break };
        // Kept and skipped when its kind is newer than this helper (`Unknown`).
        envelopes.push(Envelope::decode(bytes).ok_or_else(broken)?);
        at = buffer.len() - c.left();
    }
    buffer.drain(..at);
    Ok(envelopes)
}

/// An envelope's route (none for a kind this helper does not know).
/// What tells the app that object's value is larger than the link carries (`Out::take`): the value's own error
/// where it has one (git state, a chat listing), else the value as gone (the other chat values) or empty and cut
/// (a files listing); none for kinds no waiter waits on (a terminal's event, a state's piece), which are dropped.
fn too_large(n: &messages::api::EnvelopeNotify, limit: u64) -> Option<Envelope> {
    use messages::api::{Notify, notify};
    let why = format!("too_large: the value is larger than the link carries ({limit} bytes)");
    let replaced = match Notify::read(n.part, n.notify, &n.data)? {
        Notify::Git(notify::Git::State(update)) => Notify::Git(notify::Git::State(messages::api::GitUpdate { state: None, error: Some(why), ..update })),
        Notify::Chat(notify::Chat::Listing(mut state)) => {
            state.listing = state.listing.map(|listing| messages::api::ChatListing { blocks: listing.blocks, open: listing.open, generation: listing.generation, error: Some(why), ..Default::default() });
            Notify::Chat(notify::Chat::Listing(state))
        }
        Notify::Chat(notify::Chat::Text(state)) => Notify::Chat(notify::Chat::Text(messages::api::ChatTextState { text: Some(why), ..state })),
        Notify::Chat(notify::Chat::Records(state)) => Notify::Chat(notify::Chat::Records(messages::api::ChatRecordsState { records: None, ..state })),
        Notify::Chat(notify::Chat::List(state)) => Notify::Chat(notify::Chat::List(messages::api::ChatListState { list: None, ..state })),
        Notify::Chat(notify::Chat::Catalog(state)) => Notify::Chat(notify::Chat::Catalog(messages::api::ChatCatalogState { catalog: None, ..state })),
        Notify::Files(notify::Files::Listing(update)) => Notify::Files(notify::Files::Listing(messages::api::FilesListingUpdate {
            listing: messages::api::FilesListing { entries: Vec::new(), identity: update.listing.identity }, truncated: true, ..update })),
        _ => return None,
    };
    let (part, id) = replaced.id();
    Some(Envelope::Notify(messages::api::EnvelopeNotify { route: n.route, part, notify: id, data: replaced.encoded() }))
}

/// The host route of what came from it, which its numbers read (`Out::take`).
fn hosted(envelope: &Envelope) -> Option<u64> {
    route(envelope).filter(|route| *route != 0 && matches!(envelope, Envelope::Notify(_) | Envelope::Result(_)))
}

pub(crate) fn route(envelope: &Envelope) -> Option<u64> {
    match envelope {
        Envelope::Call(e) => Some(e.route),
        Envelope::Cancel(e) => Some(e.route),
        Envelope::Result(e) => Some(e.route),
        Envelope::Notify(e) => Some(e.route),
        Envelope::Unknown(..) => None,
    }
}

/// `envelope` on `route`.
pub(crate) fn routed(envelope: Envelope, route: u64) -> Envelope {
    match envelope {
        Envelope::Call(e) => Envelope::Call(messages::api::EnvelopeCall { route, ..e }),
        Envelope::Cancel(e) => Envelope::Cancel(messages::api::EnvelopeCancel { route, ..e }),
        Envelope::Result(e) => Envelope::Result(messages::api::EnvelopeResult { route, ..e }),
        Envelope::Notify(e) => Envelope::Notify(messages::api::EnvelopeNotify { route, ..e }),
        unknown @ Envelope::Unknown(..) => unknown,
    }
}

/// The spec's send queues, the highest first ("How protocol works?": "N queues: [keystrokes, commands (move tab, etc),
/// notifications, pty/mux state changes, files] ... nothing from lower priority queue can be send before previous is
/// exhausted"; "queues are for all ptys/terminals, not per single pty"): an envelope's by its part and command
/// (`of`), never on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    Keys,
    Commands,
    Notifications,
    State,
    Files,
}

/// The pty's input calls: keystrokes.
const KEYS: [(u16, u16); 4] = [
    (commands::PtySend::PART, commands::PtySend::ID),
    (commands::PtyKey::PART, commands::PtyKey::ID),
    (commands::PtyPaste::PART, commands::PtyPaste::ID),
    (commands::PtyMouse::PART, commands::PtyMouse::ID),
];

impl Class {
    pub const ALL: [Class; 5] = [Class::Keys, Class::Commands, Class::Notifications, Class::State, Class::Files];

    /// An envelope's class by its part and command: the pty's input calls keys, other calls, cancels and results
    /// commands; a pty's events notifications (spec "Mosh": a bell or an OSC notification raises priority), its
    /// sealed history files (scrollback goes slower than the main view), the pty's and the mux's other
    /// notifications their state, the files part's files and chat.text (a tool's output or a diff: the spec's tool
    /// outputs go "via file stream/queue"), others notifications.
    pub fn of(envelope: &Envelope) -> Class {
        let text = Notify::Chat(messages::api::notify::Chat::Text(Default::default())).id();
        let ended = Notify::Ssh(messages::api::notify::Ssh::Ended(Default::default())).id();
        let event = Notify::Pty(messages::api::notify::Pty::Event(Default::default())).id();
        let history = Notify::Pty(messages::api::notify::Pty::History(Default::default())).id();
        match envelope {
            Envelope::Call(c) if KEYS.contains(&(c.part, c.command)) => Class::Keys,
            // The route's retirement precedes the pending-call failures it causes, like cancellation.
            Envelope::Notify(n) if (n.part, n.notify) == ended => Class::Commands,
            Envelope::Notify(n) if (n.part, n.notify) == event => Class::Notifications,
            Envelope::Notify(n) if (n.part, n.notify) == history => Class::Files,
            Envelope::Notify(n) if [commands::PtyOpen::PART, commands::MuxOpen::PART].contains(&n.part) => Class::State,
            Envelope::Notify(n) if n.part == commands::FilesOpen::PART || (n.part, n.notify) == text => Class::Files,
            Envelope::Notify(_) => Class::Notifications,
            _ => Class::Commands,
        }
    }
}

/// Remaining encoded-byte allowance after this class and everything ahead of it. Counting a stream length on UDP
/// is conservative too; stop before encoding a payload that already consumes the allowance.
fn allowance<'a>(envelopes: impl Iterator<Item = &'a Envelope>, class: Class, mut room: usize) -> usize {
    for envelope in envelopes.filter(|e| Class::of(e) <= class) {
        if payload(envelope) >= room { return 0; }
        let mut bytes = Vec::new();
        messages::wire::sized(&mut bytes, |out| envelope.write(out));
        room = room.saturating_sub(bytes.len());
    }
    room
}

/// The bytes an envelope carries (params, data, an outcome), without its framing.
fn payload(envelope: &Envelope) -> usize {
    match envelope {
        Envelope::Call(e) => e.params.len(),
        Envelope::Notify(e) => e.data.len(),
        Envelope::Result(e) => match &e.outcome {
            Outcome::Ok(bytes) | Outcome::Unknown(_, bytes) => bytes.len(),
            Outcome::Error(text) => text.len(),
            _ => 0,
        },
        Envelope::Unknown(_, bytes) => bytes.len(),
        _ => 0,
    }
}

/// Upstream's requests.backlog (2dc162c9 helper/core/src/helper/client.rs `BACKLOG`, `BACKLOG_BYTES`): a peer is read
/// while fewer than this many envelopes above the output classes (answers, notifications) wait to go, and fewer than
/// these many of their payload bytes. A peer flooding calls whose answers it does not read cannot grow the queue
/// without limit; one large answer still goes whole. Output (state, files) does not count: `allowance` already holds
/// back what produces it. Only that peer stops being read; what waits keeps its classes' order.
const BACKLOG: usize = 256;
const BACKLOG_BYTES: usize = 1 << 20;

/// A whole state's stream: its route, part, kind and object (the protocol's `state` fields, `Notify::state`). An
/// object's states are last-wins (spec "Mosh"); order counts only inside an object. A view's history
/// (pty.history) is an object's stream too, but each one is kept (`whole`: false): its rows go once, so the
/// next is made only once the last is taken, never in its place.
pub type Stream = (u64, u16, u16, Vec<u8>);

/// The stream of a whole state or of a view's history; none for anything else. A chat's values (`chat_value`) are whole
/// states too, though the protocol does not declare them so: each is its object's value as it is now (`chat.rs`
/// `changed`), so a newer one takes the waiting one's place and, on a link that says what it took, waits while the last
/// one flies, as a screen does (docs/architecture.md, State is the newest value).
pub fn stream(envelope: &Envelope) -> Option<Stream> {
    let Envelope::Notify(n) = envelope else { return None };
    let object = match whole((n.part, n.notify)) {
        true => Notify::state(n.part, n.notify, &n.data).or_else(|| chat_value((n.part, n.notify)).then(|| {
            // Its first field, the client's object: what the value is of, without reading the value.
            let mut cursor = Cursor::new(&n.data);
            <u32 as messages::wire::Element>::element(&mut cursor).map(|object| object.to_le_bytes().to_vec())
        }).flatten()),
        false => messages::api::PtyHistoryUpdate::decode(&n.data).map(|h| h.object.to_le_bytes().to_vec()),
    };
    object.map(|object| (n.route, n.part, n.notify, object))
}

/// A chat's values on the link (`chat.list`, `.listing`, `.records`, `.catalog`): each its object's whole value.
pub(crate) fn chat_value(kind: (u16, u16)) -> bool {
    use messages::api::notify::Chat;
    [Notify::Chat(Chat::List(Default::default())).id(), Notify::Chat(Chat::Listing(Default::default())).id(),
     Notify::Chat(Chat::Records(Default::default())).id(), Notify::Chat(Chat::Catalog(Default::default())).id()].contains(&kind)
}

/// Whether a stream of this part and kind is whole states (a newer one replaces the waiting one), not a view's history.
pub(crate) fn whole(kind: (u16, u16)) -> bool {
    kind != Notify::Pty(messages::api::notify::Pty::History(Default::default())).id()
}

/// Whether a whole state like `notify` on `route` would go now on a link whose `busy` streams wait (spec "State machines"):
/// a part makes an object's state only then, from what it shows then.
pub fn open(busy: &std::collections::BTreeSet<Stream>, route: u64, notify: &Notify) -> bool {
    let (part, id) = notify.id();
    stream(&Envelope::Notify(messages::api::EnvelopeNotify { route, part, notify: id, data: notify.encoded() })).is_none_or(|stream| !busy.contains(&stream))
}

/// A once-notification's key (whose it is: its route, part, kind and the protocol's `once` fields, a union by its
/// variant) and its lifetime (ms; spec "Mosh"); none for anything else.
pub fn once(envelope: &Envelope) -> Option<(Stream, Option<u64>)> {
    let Envelope::Notify(n) = envelope else { return None };
    Notify::once(n.part, n.notify, &n.data).map(|(key, life)| ((n.route, n.part, n.notify, key), life))
}

/// An envelope waiting to go: its sequence (the result fence's order), its whole state's stream or its
/// once-notification's key (a newer one of the same takes its place), when it expires (a once-notification's).
struct Waiting {
    sequence: u64,
    envelope: Envelope,
    /// Its encoded size, framing included (`Queue::bytes`).
    size: usize,
    state: Option<Stream>,
    once: Option<Stream>,
    deadline: Option<u64>,
}

/// Envelopes waiting to go, a queue per class: the highest class's first, each class in order. `flying`: the streams
/// whose last state the receiver has not taken yet (its link keeps it): their next one waits (spec "State machines", "no
/// screen N+1 while N isn't processed"). `now`: its link's clock, set as it sends; `expired`: once-notifications
/// dropped past their lifetime (spec "Mosh": better skip than late).
#[derive(Default)]
pub struct Queue {
    classes: [VecDeque<Waiting>; Class::ALL.len()],
    sequence: u64,
    pub(crate) flying: std::collections::BTreeSet<Stream>,
    pub(crate) now: u64,
    pub(crate) expired: u64,
    /// The encoded size of what waits, framing included.
    bytes: usize,
}

impl Queue {
    pub(crate) fn budget(&self, class: Class, room: usize) -> usize {
        allowance(self.classes.iter().flatten().map(|w| &w.envelope), class, room)
    }

    /// `envelope` at the back of its class; a newer whole state of an object, or once-notification of a pane's kind
    /// (spec "Mosh"), takes the place (and sequence: the result fence) of the waiting one instead, unless something else of
    /// its route and part waits after that one (an object's end, an object reopened under its id).
    pub fn push(&mut self, envelope: Envelope) {
        self.sequence = self.sequence.checked_add(1).expect("send queue sequence exhausted");
        let (state, once) = (stream(&envelope), once(&envelope));
        let deadline = once.as_ref().and_then(|(_, life)| *life).map(|life| self.now.saturating_add(life));
        let once = once.map(|(key, _)| key);
        let mut encoded = Vec::new();
        messages::wire::sized(&mut encoded, |out| envelope.write(out));
        let size = encoded.len();
        self.bytes += size;
        let queue = &mut self.classes[Class::of(&envelope) as usize];
        let own = state.as_ref().filter(|s| whole((s.1, s.2))).or(once.as_ref());
        let place = own.and_then(|own| queue.iter_mut().rev()
            .take_while(|w| w.state.is_some() || w.once.is_some() || !matches!(&w.envelope, Envelope::Notify(n) if (n.route, n.part) == (own.0, own.1)))
            .find(|w| w.state.as_ref().or(w.once.as_ref()) == Some(own)));
        match place {
            Some(waiting) => {
                self.bytes -= waiting.size;
                (waiting.envelope, waiting.deadline, waiting.size) = (envelope, deadline, size);
            }
            None => queue.push_back(Waiting { sequence: self.sequence, envelope, size, state, once, deadline }),
        }
    }

    pub fn len(&self) -> usize {
        self.classes.iter().map(VecDeque::len).sum()
    }

    /// The encoded size of what waits, framing included.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// The streams whose next state waits: one in flight or waiting here.
    pub(crate) fn busy(&self) -> std::collections::BTreeSet<Stream> {
        self.classes.iter().flatten().filter_map(|w| w.state.clone()).chain(self.flying.iter().cloned()).collect()
    }

    /// Whether its peer is read now: fewer than BACKLOG envelopes above the output classes wait, and fewer than
    /// BACKLOG_BYTES of their payload.
    fn open(&self) -> bool {
        let (mut count, mut bytes) = (0, 0);
        for (_, envelope) in self.iter(Class::Keys).take_while(|(class, _)| *class < Class::State) {
            (count, bytes) = (count + 1, bytes + payload(envelope));
            if count >= BACKLOG || bytes >= BACKLOG_BYTES { return false; }
        }
        true
    }

    /// What waits in the classes from `from` down, in the order it goes.
    pub fn iter(&self, from: Class) -> impl Iterator<Item = (Class, &Envelope)> {
        self.waiting(from).map(|(class, envelope, _)| (class, envelope))
    }

    /// `iter`, with each one's deadline (a once-notification's).
    pub(crate) fn waiting(&self, from: Class) -> impl Iterator<Item = (Class, &Envelope, Option<u64>)> {
        Class::ALL.into_iter().zip(&self.classes).skip(from as usize).flat_map(|(class, queue)| queue.iter().map(move |w| (class, &w.envelope, w.deadline)))
    }

    /// Drops (and counts) the once-notifications past their lifetime at `now`.
    pub(crate) fn expire(&mut self) {
        let now = self.now;
        for queue in &mut self.classes {
            let before = queue.len();
            queue.retain(|w| {
                let keep = w.deadline.is_none_or(|deadline| deadline >= now);
                if !keep { self.bytes -= w.size }
                keep
            });
            self.expired += (before - queue.len()) as u64;
        }
    }

    /// Where the next to go of these classes waits; None while nothing there may go yet.
    fn first(&self, from: Class, to: Class) -> Option<(usize, usize)> {
        // Upstream wire::Message::select: a response may pass bulk output, never an earlier semantic notice.
        // Keeping the enqueue sequence leaves priorities intact: keys pass the fence, and later state waits.
        let event = Notify::Pty(messages::api::notify::Pty::Event(Default::default())).id();
        let gone = Notify::Pty(messages::api::notify::Pty::Gone(Default::default())).id();
        let (classes, flying) = (&self.classes, &self.flying);
        (from as usize..=to as usize).find_map(|class| {
            let mut held = Vec::new();
            let at = classes[class].iter().position(|w| match &w.state {
                Some(s) if flying.contains(s) => { held.push((s.0, s.1)); false }
                Some(_) => true,
                None => !matches!(&w.envelope, Envelope::Notify(n) if held.contains(&(n.route, n.part))),
            })?;
            let waiting = &classes[class][at];
            let fenced = matches!(waiting.envelope, Envelope::Result(_)) && classes.iter().flatten().any(|before| {
                before.sequence < waiting.sequence && matches!(&before.envelope, Envelope::Notify(n) if Class::of(&before.envelope) != Class::Files
                    && (n.part != commands::PtyOpen::PART || [event, gone].contains(&(n.part, n.notify))))
            });
            (!fenced).then_some((class, at))
        })
    }

    /// The next to go of the classes from `from` down to `to`, with its stream and its deadline: in each class the first
    /// that is not a state of a stream in flight. Another object's state may pass such a state; nothing else of
    /// its route and part does (an object's end has no stream to tell whose it is). Once-notifications past their
    /// lifetime are dropped first.
    pub(crate) fn next(&mut self, from: Class, to: Class) -> Option<(Envelope, Option<Stream>, Option<u64>)> {
        self.expire();
        let (class, at) = self.first(from, to)?;
        let waiting = self.classes[class].remove(at)?;
        self.bytes -= waiting.size;
        Some((waiting.envelope, waiting.state, waiting.deadline))
    }

    pub fn pop(&mut self, from: Class, to: Class) -> Option<Envelope> {
        self.next(from, to).map(|(envelope, ..)| envelope)
    }
}

/// What the link's envelopes run over.
pub trait Link {
    /// What it reads and writes kept on the reactor's `tape` (a recording reactor's link; tape.rs).
    fn taped(&mut self, _tape: &crate::tape::Tape,_inputs:&crate::io::Inputs)->io::Result<()> {Ok(())}
    /// Consume an authenticated client takeover; no per-client state may cross it.
    fn restarted(&mut self) -> bool { false }
    /// Consume a takeover whose new epoch was explicitly authorized by SSH discovery (safe to reset policy ceilings).
    fn authorized_restart(&mut self) -> bool { false }
    /// A UDP server's port and the client epoch it runs on now: after an authorized restart, the epoch that took over,
    /// which the reactor matches against the epochs its own `udp.open` calls were issued (`Reactor::restarted`).
    fn epoch(&self) -> Option<(u16, u64)> { None }
    fn report(&self) -> Option<messages::api::LocalLink> { None }
    fn rto(&self) -> Option<u64> { None }
    fn password(&mut self, _enabled: bool) {}
    fn timing(&mut self, _timing: &crate::timing::Timing) {}
    /// Conservative encoded-byte admission for this class, after transport queues and pacing.
    fn budget(&self, now: u64, class: Class) -> usize;
    /// The streams whose next state would wait (one in flight or waiting): none for a link that cannot know.
    fn busy(&self) -> std::collections::BTreeSet<Stream> { Default::default() }

    fn descriptors(&self) -> Vec<(crate::io::Descriptor,bool,bool)>;

    fn deadline(&self, _now: u64) -> Option<u64> {
        None
    }

    /// The envelopes that came (readiness in `fds`' order); None once the link ended.
    fn receive(&mut self, now: u64, ready: &[(bool, bool)]) -> io::Result<Option<Vec<Envelope>>>;

    /// Envelopes to send: what waits goes the highest class first.
    fn send(&mut self, now: u64, envelopes: Vec<Envelope>) -> io::Result<()>;

    /// This side is done with it.
    fn end(&mut self, _now: u64) {}
}

/// What asks a helper on ssh's channel for its heartbeat (spec "helper interfaces": "we add env variable that signales
/// that helper to start sending heartbeat ... about how much bytes it received"): set by ssh.open.
pub const HEARTBEAT: &str = "DISPATCH_HELPER_HEARTBEAT";

/// A short address for a Unix socket, retaining its directory while the address is used. Linux's descriptor path
/// avoids sun_path's length bound even when HOME is deep; macOS has no descriptor path, so there a path past sun_path's
/// 104 bytes (a deep HOME; a test root under /private/tmp) is named through a link to its directory in a fresh private
/// folder under /tmp, removed when the directory is let go. The socket itself stays in the private run directory.
pub fn socket(path: &std::path::Path) -> io::Result<(Held, std::path::PathBuf)> {
    let parent = path.parent().ok_or_else(|| io::Error::other("socket has no directory"))?;
    let mut held = Held { file: File::open(parent)?, link: None };
    let name = path.file_name().expect("socket name");
    if cfg!(target_os = "linux") {
        let address = std::path::PathBuf::from(format!("/proc/self/fd/{}", held.file.as_raw_fd())).join(name);
        return Ok((held, address));
    }
    if !path.is_absolute() || path.as_os_str().len() < 104 { return Ok((held, path.to_path_buf())) }
    use std::os::unix::ffi::OsStrExt;
    unsafe extern "C" { fn mkdtemp(template: *mut std::ffi::c_char) -> *mut std::ffi::c_char; }
    let mut template = *b"/tmp/dispatch-socket-XXXXXXXX\0";
    // SAFETY: mkdtemp fills the live NUL-terminated template in place and makes that folder 0700.
    if unsafe { mkdtemp(template.as_mut_ptr().cast()) }.is_null() { return Err(io::Error::last_os_error()) }
    let folder = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&template[..template.len() - 1]));
    held.link = Some(folder.clone());
    std::os::unix::fs::symlink(parent, folder.join("d"))?;
    Ok((held, folder.join("d").join(name)))
}

/// A socket's directory, held while its address (`socket`) is used; on macOS also the link folder naming it, removed
/// with it.
pub struct Held { file: File, link: Option<std::path::PathBuf> }
impl std::ops::Deref for Held { type Target = File; fn deref(&self) -> &File { &self.file } }
impl Drop for Held {
    fn drop(&mut self) {
        if let Some(folder) = self.link.take() { let _ = std::fs::remove_file(folder.join("d")); let _ = std::fs::remove_dir(folder); }
    }
}

/// A listener at `path`, bound at its address (`socket`).
pub fn listen(path: &std::path::Path) -> io::Result<std::os::unix::net::UnixListener> {
    let (_directory, address) = socket(path)?;
    std::os::unix::net::UnixListener::bind(address)
}

/// A stream connected to the Unix socket at `path`, reached at its address (`socket`).
pub fn connect(path: &std::path::Path) -> io::Result<UnixStream> {
    let (_directory, address) = socket(path)?;
    UnixStream::connect(address)
}

/// The address another process of this account connects to for the Unix socket at `path`, whose directory this
/// process holds as `directory`: the path itself while it fits sun_path; past it, on Linux, this process's descriptor
/// path of that directory, valid while `directory` is held (upstream core hooks.rs routes the same way). A deep HOME
/// must not end what a socket below it serves.
pub fn outside(path: &std::path::Path, directory: &File) -> std::path::PathBuf {
    if cfg!(target_os = "linux") && path.as_os_str().len() >= 108 {
        std::path::PathBuf::from(format!("/proc/{}/fd/{}", std::process::id(), directory.as_raw_fd())).join(path.file_name().expect("socket name"))
    } else {
        path.to_path_buf()
    }
}

/// The same envelope stream over a connected local socket, between two helpers (the plain-SSH stand-in, an attached
/// launcher, a viewer's door): each end says what it took (spec "helper interfaces"), and paces what it sends once it hears the
/// other end say so (so both ends of two helpers pace, as ssh's channel does).
pub fn pipe(stream: UnixStream) -> io::Result<Pipe> {
    let mut pipe = Pipe::new(File::from(OwnedFd::from(stream.try_clone()?)), File::from(OwnedFd::from(stream)), None, false)?;
    pipe.paced = Some(Paced::default());
    Ok(pipe)
}

/// How often a heartbeat goes at least, ms (the spec: "once per sec?").
const BEAT: u64 = 1000;

/// The pace's bounds on ssh's channel, bytes: what may always be in flight (before anything is measured) and what
/// never needs to be (growth past it means nothing), as sync's own connection bounds its bulk data (flight.rs).
const FLOOR: usize = 2 * crate::udp::conn::CONFIG.budget;
const CEILING: usize = crate::udp::conn::CONFIG.inflight / 2;

/// Who is at the other end of the link the parts serve: what a part sends can differ by it (whole values to the app,
/// changes to a parent helper). The app unless said (a part's own tests drive it as the app).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Peer {
    /// The app: on standard input and output (`local` as it starts it) or the C entry.
    #[default]
    App,
    #[cfg(feature="capture")]
    Journal,
    /// A parent helper on ssh's channel (ssh.open's `local`, asked for the heartbeat).
    Ssh,
    /// A parent helper over our UDP protocol (udp.open's server).
    Udp,
}

impl Peer {
    /// The largest envelope its link reads: `LIMIT`; the app's own journal carries what the app records whole, up to a
    /// capture record's bound (upstream's app wrote its journal itself, never framed).
    pub fn limit(self) -> u64 {
        match self {
            #[cfg(feature="capture")]
            Peer::Journal => captures::LIMIT as u64,
            _ => LIMIT,
        }
    }
}

impl Peer {
    pub(crate) fn journal(self)->bool {
        #[cfg(feature="capture")]
        if self==Self::Journal{return true}
        false
    }
}

/// A byte stream (standard input and output, a socket pair, ssh's channel: the lease that keeps it): the envelopes
/// framed, written without blocking, the bytes received and sent counted. What is written is past overtaking, so
/// envelopes wait in `queue` until the stream took what it was given, a chunk at a time; between two helpers on ssh's
/// channel (`paced`) until the pace has room, as much as it has.
pub struct Pipe {
    timing: crate::timing::Timing,
    link: crate::udp::socket::Link,
    buffer: Vec<u8>,
    chunk: Vec<u8>,
    pub lease: Option<crate::io::Resource<Lease>>,
    queue: Queue,
    received: u64,
    sent: u64,
    /// The largest envelope it reads (`Peer::limit`).
    limit: u64,
    paced: Option<Paced>,
    /// Where a host's link keeps what it does besides its bytes (its end, what ssh said): the reactor's tape, its section.
    pub taped: (crate::tape::Tape, String),
    #[cfg(feature = "frames")]
    pub(crate) capture: Recording,
}

/// Active linked entries share one case's capture pattern. Each entry owns its registration until close; an entry
/// from another case cannot replace that pattern while any current entry still records.
#[cfg_attr(not(feature = "frames"), allow(dead_code))]
struct Linked { pattern: Option<std::ffi::OsString>, entries:std::collections::BTreeSet<u64> }
static LINKED: std::sync::Mutex<Option<Linked>> = std::sync::Mutex::new(None);

/// The capture pattern this process records under (captures README "Helper link recording"): the linked entry's while
/// one is open (an app setting the environment while the helper's threads read it would race), else DISPATCH_CAPTURE.
pub fn pattern() -> Option<std::ffi::OsString> {
    match &*LINKED.lock().unwrap() { Some(linked) => linked.pattern.clone(), None => std::env::var_os("DISPATCH_CAPTURE") }
}

/// A link's recording, in a capture build with DISPATCH_CAPTURE set (captures README "Helper link recording"): its
/// streams in one file beside the configured capture, on one clock. An observation that fails drops it uncertified and
/// never changes the program (`captures::record`). Shared (`share`) by what records beside the link from another
/// thread (the helper's fixture I/O): one order over all its streams.
#[cfg(feature = "frames")]
#[derive(Default)]
pub struct Recording(std::sync::Arc<std::sync::Mutex<Option<(captures::Writer<File>, std::time::Instant, Vec<String>)>>>);

#[cfg(feature = "frames")]
impl Recording {
    /// `file` (a name) beside DISPATCH_CAPTURE's path (its folder made when missing), `streams` opened under that
    /// configured pattern (as raw bytes) and this process; none without DISPATCH_CAPTURE.
    pub fn open(file: &str, streams: &[(&str, captures::Kind)]) -> Recording {
        use std::os::unix::{ffi::OsStrExt, fs::DirBuilderExt};
        let Some(system) = pattern() else { return Recording::default() };
        let path = std::path::Path::new(&system).with_file_name(file);
        Recording(std::sync::Arc::new(std::sync::Mutex::new(captures::record(|| {
            // The native writer uses the physical destination; captures refer to their sibling system file.
            let name = std::path::Path::new(&system).file_name()
                .ok_or_else(|| io::Error::other("capture pattern has no file name"))?;
            if let Some(folder) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
            }
            let mut writer = captures::Writer::new(captures::fresh(&path)?)?;
            for (stream, kind) in streams {
                writer.push(&captures::Entry { stream: (*stream).into(), clock: 0, error: None,
                    event: captures::Event::Open(captures::Open { kind: *kind, name: name.as_bytes().to_vec(), pid: Some(std::process::id()) }) })?;
            }
            Ok((writer, std::time::Instant::now(), streams.iter().map(|(stream, _)| stream.to_string()).collect()))
        }))))
    }

    /// The same recording, for what records beside its link (its streams in the one file, in one order).
    pub fn share(&self) -> Recording { Recording(self.0.clone()) }

    pub fn on(&self) -> bool { self.0.lock().unwrap().is_some() }

    fn observe(&self, write: impl FnOnce(&mut captures::Writer<File>, u64, &mut Vec<String>) -> io::Result<()>) {
        let mut recording = self.0.lock().unwrap();
        if let Some((mut writer, start, mut streams)) = recording.take() {
            let clock = start.elapsed().as_nanos().try_into().expect("capture clock fits u64");
            *recording = captures::record(|| write(&mut writer, clock, &mut streams).map(|()| (writer, start, streams)));
        }
    }

    /// `stream` opened now (`kind`, named `name`), closed by `end` or with the recording.
    pub fn begin(&self, stream: &str, kind: captures::Kind, name: &[u8]) {
        let event = captures::Event::Open(captures::Open { kind, name: name.to_vec(), pid: Some(std::process::id()) });
        self.observe(|writer, clock, streams| {
            streams.push(stream.into());
            writer.push(&captures::Entry { stream: stream.into(), clock, event, error: None })
        });
    }

    /// `stream` (opened by `begin`) closed now.
    pub fn end(&self, stream: &str) {
        self.observe(|writer, clock, streams| {
            streams.retain(|open| open != stream);
            writer.push(&captures::Entry { stream: stream.into(), clock, event: captures::Event::Close, error: None })
        });
    }

    /// Whole envelopes read or written on `stream`.
    pub fn frames(&self, stream: &str, read: bool, bytes: &[u8]) {
        self.observe(|writer, clock, _| writer.frames(stream, clock, read, bytes));
    }

    /// One record (`op`, its arguments and answer) on records `stream`.
    pub fn record(&self, stream: &str, op: &str, args: Vec<u8>, output: Vec<u8>) {
        let event = captures::Event::Record(op.into(), args, output);
        self.observe(|writer, clock, _| writer.push(&captures::Entry { stream: stream.into(), clock, event, error: None }));
    }

    /// One datagram read from or written to `peer` on `stream`.
    pub fn datagram(&self, stream: &str, read: bool, bytes: &[u8], peer: std::net::SocketAddr) {
        let peer = Some(captures::Peer { address: peer.to_string(), tos: 0 });
        let event = if read { captures::Event::Read(bytes.to_vec(), peer) } else { captures::Event::Write(bytes.to_vec(), peer) };
        self.observe(|writer, clock, _| writer.push(&captures::Entry { stream: stream.into(), clock, event, error: None }));
    }

    /// Its streams closed and the file certified; nothing more after.
    pub fn close(&self) {
        if let Some((mut writer, start, streams)) = self.0.lock().unwrap().take() {
            let clock: u64 = start.elapsed().as_nanos().try_into().expect("capture clock fits u64");
            let _ = captures::record(|| {
                for stream in &streams {
                    writer.push(&captures::Entry { stream: stream.clone(), clock, event: captures::Event::Close, error: None })?;
                }
                writer.finish().map(drop)
            });
        }
    }
}

/// Both ends of ssh's channel between two helpers say how many bytes they received (`ssh.received`, the spec's
/// heartbeat: it "allows pacing/prioritization"): after a read that brought more than heartbeats, and within a second
/// of an envelope they have not said yet (files whose acknowledgement waits). Nothing but heartbeats since, nothing
/// said, as the app's link (DispatchLink `fresh`): an idle link is quiet, and two ends never answer each other's
/// heartbeats. An envelope always goes whole (`drain`), so bytes of one that has not all come yet are said with it.
/// From those each keeps in flight what sync's pace allows (pace.rs: the delivery rate times the round trip, and at
/// most `QUEUE` ms of queue at the bottleneck), so what a person waits for waits about a round trip behind what went
/// before it, not a buffer's worth: the rest still waits here, to be overtaken.
#[derive(Default)]
struct Paced {
    pace: Pace,
    /// All-traffic measurements for reporting; bulk uses its own samples so that unavoidable serialization of a
    /// file envelope is not mistaken for queueing against a tiny control message's round trip.
    path: Pace,
    /// Each batch's end, size, bulk and path stamps, send time and whether it carried files.
    marks: VecDeque<(u64, usize, (u64, u64), (u64, u64), u64, bool)>,
    /// The other end's count; this end's as it last said it; when the next heartbeat goes at the latest.
    heard: u64,
    said: u64,
    beat: (u64, u64),
    /// An envelope other than a heartbeat came since this end last said what it took.
    fresh: bool,
    /// Where this end's heartbeats lie in what it sent, past what the other end said it took: each run of them with no
    /// batch between, its end and size (so at most one more than the batches in flight).
    beats: VecDeque<(u64, u64)>,
    /// The due time and encoded bytes of complete file envelopes awaiting a cumulative acknowledgement.
    pending: Option<(u64, usize)>,
    /// Each state in flight: where its batch ended, its stream (its queue's `flying` until the other end took it).
    states: Vec<(u64, Stream)>,
    /// What this end sends is paced (built paced, or the other end said what it took); else it only says what it took.
    on: bool,
}

impl Paced {
    /// Bytes in flight for the pace: what this end sent past what the other end said it took, but its heartbeats. They
    /// are no news there, so the other end may leave them unsaid for long: a run of them (each a file's acknowledgement)
    /// would otherwise close the window for good.
    fn flight(&self, sent: u64) -> usize {
        let beats: u64 = self.beats.iter().map(|(end, size)| end - (end - size).max(self.heard)).sum();
        (sent - self.heard - beats) as usize
    }

    /// A heartbeat of `size` bytes went, ending at `end`.
    fn beat(&mut self, end: u64, size: u64) {
        match self.beats.back_mut() {
            Some(run) if run.0 + size == end => *run = (end, run.1 + size),
            _ => self.beats.push_back((end, size)),
        }
    }
}

impl Pipe {
    pub fn new(input: File, output: File, lease: Option<Lease>, paced: bool) -> io::Result<Pipe> {
        let (link, paced) = (crate::udp::socket::Link::stream(input, output)?, paced.then(|| Paced { on: true, ..Default::default() }));
        let lease=lease.map(|lease|crate::io::Resource::open(Default::default(),String::new(),Some(lease))).transpose()?;
        Ok(Pipe { timing: Default::default(), link, buffer: Vec::new(), chunk: vec![0; 1 << 16], lease, queue: Queue::default(), received: 0, sent: 0, limit: LIMIT, paced,
            taped: Default::default(),
            #[cfg(feature = "frames")]
            capture: Recording::default(),
        })
    }

    /// The link serving `peer` on `input` and `output`: paced with a parent helper on ssh's channel, reading what its
    /// peer may send (`Peer::limit`).
    pub fn serving(input: File, output: File, peer: Peer) -> io::Result<Pipe> {
        Ok(Pipe { limit: peer.limit(), ..Pipe::new(input, output, None, peer == Peer::Ssh)? })
    }

    /// A host's link kept on a recording reactor's `tape` as `section` (tape.rs): its reads and writes, its end.
    pub fn record(&mut self,tape:&crate::tape::Tape,section:&str,inputs:&crate::io::Inputs)->io::Result<()>{
        if !tape.recording(){return Ok(())}
        self.link.taped(tape,section,inputs)?;
        let has=tape.fact(section,"lease",Vec::new(),||Ok(crate::value::boolean(self.lease.is_some()).encoded()),|bytes|{let v=crate::value::read(bytes)?;crate::value::view(&v).boolean().ok_or_else(||io::ErrorKind::InvalidData.into())})?;
        if has{self.lease.as_mut().expect("the physical lease was observed").taped(tape,format!("{section}/lease"))?;}
        self.taped=(tape.clone(),section.into());Ok(())
    }

    #[cfg(feature="capture")]
    pub fn replayed(tape:&crate::tape::Tape,section:&str,paced:bool,inputs:&crate::io::Inputs)->io::Result<Pipe>{
        let link=crate::udp::socket::Link::replayed(tape,section,false,None,inputs)?;
        let has=tape.fact(section,"lease",Vec::new(),||unreachable!("replay never creates a lease"),|bytes|{let v=crate::value::read(bytes)?;crate::value::view(&v).boolean().ok_or_else(||io::ErrorKind::InvalidData.into())})?;
        let lease=has.then(||crate::io::Resource::open(tape.clone(),format!("{section}/lease"),None)).transpose()?;
        // Paced as the live link it stands for: ssh's channel (`paced`, relay.rs Remote::new) from the start, one made by
        // `pipe()` (an attached launcher, the plain-SSH stand-in's socket pair) once the other end says what it took,
        // saying itself what it took meanwhile.
        let paced=if paced{Paced{on:true,..Default::default()}}else{Paced::default()};
        Ok(Pipe{timing:Default::default(),link,buffer:Vec::new(),chunk:vec![0;1<<16],lease,queue:Queue::default(),received:0,sent:0,limit:LIMIT,paced:Some(paced),taped:(tape.clone(),section.into()),capture:Recording::default()})
    }

    /// Bytes the next batch may take: a chunk; paced, what the pace has room for (none while it is full).
    fn room(&self) -> usize {
        let Some(paced) = self.paced.as_ref().filter(|p| p.on) else { return self.chunk.len() };
        paced.pace.window(FLOOR, CEILING).saturating_sub(paced.flight(self.sent))
    }

    /// Writes urgent traffic immediately; file envelopes are spread across a round trip, so a large window does
    /// not become a burst in SSH's and TCP's buffers where urgent traffic cannot overtake it.
    fn drain(&mut self, now: u64) -> io::Result<()> {
        self.queue.now = now;
        for _ in 0..self.queue.len() {
            let room = self.room();
            if self.link.busy() { break; }
            let mut bytes = Vec::new();
            let through = if room == 0 { Class::Keys } else if self.paced.as_ref().is_some_and(|p| p.on) { Class::State } else { Class::Files };
            let mut states = Vec::new();
            for _ in 0..self.queue.len() {
                let Some((envelope, stream, _)) = self.queue.next(Class::Keys, through) else { break };
                messages::wire::sized(&mut bytes, |out| envelope.write(out));
                states.extend(stream);
                if bytes.len() >= room { break; }
            }
            let mut bulk = false;
            if bytes.is_empty() {
                if room == 0 || self.paced.as_ref().is_some_and(|p| p.on && p.pace.when() > now) { break; }
                let Some((envelope, stream, _)) = self.queue.next(Class::Files, Class::Files) else { break };
                messages::wire::sized(&mut bytes, |out| envelope.write(out));
                states.extend(stream);
                bulk = true;
            }
            self.sent += bytes.len() as u64;
            if let Some(paced) = self.paced.as_mut().filter(|p| p.on) {
                paced.marks.push_back((self.sent, bytes.len(), paced.pace.stamp(), paced.path.stamp(), now, bulk));
                if bulk { paced.pace.sent(now, bytes.len(), FLOOR); }
                // Its states fly until the other end says it took them (`heard`); unpaced, nothing says it: none flies.
                self.queue.flying.extend(states.iter().cloned());
                paced.states.extend(states.into_iter().map(|stream| (self.sent, stream)));
            }
            #[cfg(feature = "frames")]
            self.capture.frames("link", false, &bytes);
            self.link.send(vec![bytes])?;
        }
        Ok(())
    }

    /// The other end received `bytes`: the batches it completed acknowledged to the pace (the round trip measured on
    /// the last), what waits for room goes. More than this end sent is a broken (or hostile) peer: the link ends, it is
    /// not clamped (spec "State machines"), in any build (compared, never left to an overflow check).
    fn heard(&mut self, now: u64, bytes: u64) -> io::Result<()> {
        if bytes > self.sent {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("peer acknowledged {bytes} bytes, only {} were sent", self.sent)));
        }
        let Some(paced) = &mut self.paced else { return Ok(()) };
        paced.on = true;
        let used = 2 * paced.flight(self.sent) >= paced.pace.window(FLOOR, CEILING);
        paced.heard = paced.heard.max(bytes);
        for _ in 0..paced.beats.len() {
            if paced.beats.front().is_none_or(|(end, _)| *end > paced.heard) { break }
            paced.beats.pop_front();
        }
        for (_, stream) in paced.states.extract_if(.., |(end, _)| *end <= bytes) { self.queue.flying.remove(&stream); }
        let acked = paced.marks.iter().take_while(|mark| mark.0 <= bytes).count();
        let last_bulk = paced.marks.iter().take(acked).rposition(|mark| mark.5);
        let bulk_count = paced.marks.iter().take(acked).filter(|mark| mark.5).count();
        for (index, (_, size, stamp, path, at, bulk)) in paced.marks.drain(..acked).enumerate() {
            let sample = (index + 1 == acked && (!bulk || bulk_count > 1 || size >= FLOOR / 2)).then(|| now.saturating_sub(at));
            paced.path.acked(now, size, path, sample, (FLOOR, CEILING), used);
            if bulk {
                let sample = (Some(index) == last_bulk && (bulk_count > 1 || size >= FLOOR / 2)).then(|| now.saturating_sub(at));
                paced.pace.acked(now, size, stamp, sample, (FLOOR, CEILING), used);
            }
        }
        self.drain(now)
    }

    /// Acknowledge urgent envelopes at once. File envelopes share an acknowledgement until they consume half the
    /// minimum send window, bounded by half a measured round trip; one large envelope cannot wait for another, and a
    /// final small one cannot wait for the periodic heartbeat. Partial envelopes do not elicit replies per fragment.
    fn beat(&mut self, now: u64, urgent: bool, files: usize) -> io::Result<()> {
        let Some(paced) = &mut self.paced else { return Ok(()) };
        // An end the other has not paced yet says only what it took anew (no keepalive for a peer that never answers).
        if !paced.on && self.received == paced.said { return Ok(()) }
        if files > 0 {
            let delay = paced.path.rtt().unwrap_or(2 * crate::udp::pace::QUEUE).max(2) / 2;
            let pending = paced.pending.get_or_insert((now.saturating_add(delay), 0));
            pending.1 += files;
        }
        let due = paced.pending.is_some_and(|(at, bytes)| bytes >= FLOOR / 2 || now >= at);
        if !urgent && !due && (!paced.fresh || now < self.timing.after(paced.beat)) { return Ok(()); }
        (paced.said, paced.beat, paced.pending, paced.fresh) = (self.received, (now, BEAT), None, false);
        let notify = Notify::Ssh(messages::api::notify::Ssh::Received(messages::api::SshReceived { bytes: self.received }));
        let (part, id) = notify.id();
        let mut bytes = Vec::new();
        let envelope = Envelope::Notify(messages::api::EnvelopeNotify { route: 0, part, notify: id, data: notify.encoded() });
        messages::wire::sized(&mut bytes, |out| envelope.write(out));
        self.sent += bytes.len() as u64;
        paced.beat(self.sent, bytes.len() as u64);
        #[cfg(feature = "frames")]
        self.capture.frames("link", false, &bytes);
        self.link.send(vec![bytes])
    }

    /// Its streams (all that waits written first) and the lease; a replay's has neither, what it would write last is
    /// the recording's. The other end can be finishing at once, writing its own rest (a broker and its renderer when
    /// their host ends): what it sends meanwhile is read and dropped, so neither waits for the other to read first (a
    /// socket pair holds 8 KB on macOS). A write with something waiting configured the output non-blocking.
    pub(crate) fn finish(mut self) -> io::Result<crate::ssh::Stream> {
        let mut rest = Vec::new();
        self.queue.flying.clear();
        for _ in 0..self.queue.len() {
            let Some(envelope) = self.queue.pop(Class::Keys, Class::Files) else { break };
            messages::wire::sized(&mut rest, |out| envelope.write(out));
        }
        let (tape, section) = &self.taped;
        tape.call(section, "finish", rest.clone(), || Ok(Vec::new()))?;
        let (mut input,mut output,mut pending)=self.link.into_stream().expect("a Pipe owns stream resources");
        pending.extend(rest);
        let mut reading=true;
        for _ in 0.. {
            match crate::io::flush(&mut output,&mut pending) { Err(e) if e.kind()==io::ErrorKind::BrokenPipe => break, done => done? }
            if pending.is_empty() { break; }
            let source=input.physical.as_ref().map(AsRawFd::as_raw_fd).filter(|_|reading);
            let ready=output.wait(true,|file|Ok(crate::io::wait(&std::iter::once((file.as_raw_fd(),true)).chain(source.map(|fd|(fd,false))).collect::<Vec<_>>(),None)))?;
            if !ready.get(1).is_some_and(|r|r.0) { continue; }
            match input.read(&mut self.chunk) {
                // The other end closed with what this end sent still unread: Linux reads that as a reset, the end of input.
                Ok(0) => reading=false,
                Err(e) if e.kind()==io::ErrorKind::ConnectionReset => reading=false,
                Err(e) if !matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted) => return Err(e),
                _ => {},
            }
        }
        Ok(crate::ssh::Stream{input,output,lease:self.lease})
    }
}

/// The heartbeat's (part, notify): ssh.received.
const RECEIVED: (u16, u16) = (commands::SshOpen::PART, 1);

impl Link for Pipe {
    fn taped(&mut self,tape:&crate::tape::Tape,inputs:&crate::io::Inputs)->io::Result<()>{self.record(tape,"link",inputs)}
    fn timing(&mut self, timing: &crate::timing::Timing) { self.timing = timing.clone() }
    fn report(&self) -> Option<messages::api::LocalLink> {
        Some(messages::api::LocalLink { received_bytes: self.received, sent_bytes: self.sent,
            rtt: self.paced.as_ref().and_then(|p| p.path.rtt()).map(|r| r as u32),
            delivery: self.paced.as_ref().and_then(|p| p.path.delivery()), queue: self.queue.len() as u32, expired: self.queue.expired, ..Default::default() })
    }
    fn budget(&self, _now: u64, class: Class) -> usize {
        if self.link.busy() { 0 } else { self.queue.budget(class, self.room()) }
    }
    fn busy(&self) -> std::collections::BTreeSet<Stream> { self.queue.busy() }

    fn descriptors(&self)->Vec<(crate::io::Descriptor,bool,bool)>{
        // Only while the peer does not take bytes: what waits for this end's pace waits for its heartbeats, on this input.
        let open=!self.link.busy()||self.queue.open();
        self.link.descriptors().into_iter().map(|(fd,read,write)|(fd,read&&open,write)).collect()
    }

    fn deadline(&self, _now: u64) -> Option<u64> {
        // An end the other has not paced yet beats only on what it reads: no timer of its own. Paced, its beat is due only
        // while news came (`fresh`) or files wait to be acknowledged; an idle link has no timer.
        let paced = self.paced.as_ref().filter(|p| p.on)?;
        let beat = paced.fresh.then(|| self.timing.after(paced.beat));
        let beat = [beat, paced.pending.map(|(due, _)| due)].into_iter().flatten().min();
        // Only what may go now asks for a pass: a state behind its stream's one in flight waits for the peer's heartbeat.
        let through = if self.room() == 0 { Class::Keys } else { Class::Files };
        let waiting = !self.link.busy() && self.queue.first(Class::Keys, through).is_some();
        [beat, waiting.then(|| paced.pace.when())].into_iter().flatten().min()
    }

    /// The other end's envelopes; its heartbeats are this end's (taken, never passed on).
    fn receive(&mut self, now: u64, ready: &[(bool, bool)]) -> io::Result<Option<Vec<Envelope>>> {
        if ready.get(1).is_some_and(|r| r.1) {
            self.link.flush()?;
        }
        let mut got = Vec::new();
        let (mut urgent, mut files) = (false, 0);
        if ready.first().is_some_and(|r| r.0) {
            let (buffer, received) = (&mut self.buffer, &mut self.received);
            let read = self.link.receive(&mut self.chunk, &mut |bytes, _| (buffer.extend_from_slice(bytes), *received += bytes.len() as u64, true).2)?;
            if read.is_none() {
                return Ok(None);
            }
            #[cfg(feature = "frames")]
            let recorded = self.capture.on().then(|| self.buffer.clone());
            let incoming = bounded(&mut self.buffer, self.limit)?;
            #[cfg(feature = "frames")]
            if let Some(bytes) = recorded {
                self.capture.frames("link", true, &bytes[..bytes.len() - self.buffer.len()]);
            }
            for envelope in incoming {
                match &envelope {
                    // The peer's own (route 0): one on another route is what the peer passes on, not its heartbeat.
                    Envelope::Notify(n) if n.route == 0 && (n.part, n.notify) == RECEIVED => {
                        // A peer that says what it took is paced from then on (the app's first heartbeat opts it in).
                        if let Some(Notify::Ssh(messages::api::notify::Ssh::Received(r))) = Notify::read(n.part, n.notify, &n.data) {
                            // Made now, it has said nothing of what came before: that is news.
                            self.paced.get_or_insert_with(|| Paced { fresh: true, ..Default::default() });
                            self.heard(now, r.bytes)?;
                        }
                    }
                    _ => {
                        if Class::of(&envelope) == Class::Files {
                            let mut bytes = Vec::new();
                            messages::wire::sized(&mut bytes, |out| envelope.write(out));
                            files += bytes.len();
                        } else { urgent = true; }
                        if let Some(paced) = &mut self.paced { paced.fresh = true; }
                        got.push(envelope);
                    }
                }
            }
        }
        self.beat(now, urgent, files)?;
        self.drain(now)?;
        Ok(Some(got))
    }

    fn send(&mut self, now: u64, envelopes: Vec<Envelope>) -> io::Result<()> {
        self.queue.now = now;
        envelopes.into_iter().for_each(|envelope| self.queue.push(envelope));
        self.drain(now)
    }

    fn end(&mut self, _now: u64) {
        let _=self.link.close();
        if let Some(lease)=&mut self.lease{let _=lease.close(||{});}
        #[cfg(feature = "frames")]
        self.capture.close();
    }
}

/// What goes to the other end of the link (`peer`): envelopes, as the parts write them. And on the helper that opened
/// hosts: the parts' own calls on hosts' routes (`call`, tagged internally until their link numbers them), and what came
/// from hosts, each with the part that looks at it first (`came`; none: the app's, as it is).
#[derive(Default)]
pub struct Out {
    limits: Limits,
    /// A refused call never owned an in-flight slot, even if it reused another request's number.
    refused: Vec<Envelope>,
    pub(crate) permissions: crate::parts::permission::Grants,
    /// In-flight public calls and the old capability each was admitted under; absent in isolated part tests.
    admitted: Option<std::collections::BTreeMap<u64, (u16, &'static str)>>,
    waiting: VecDeque<messages::api::EnvelopeCall>,
    /// Objects whose notifications go under the capability their opening call was admitted with, not their part's (an
    /// attachment's read: attachments.read, not files.read); each until another call opens or closes that object.
    pub(crate) objects: std::collections::BTreeMap<(u16, u32), &'static str>,
    pub timing: crate::timing::Timing,
    pub debug: bool,
    pub links: Vec<messages::api::LocalLink>,
    pub routes: Vec<(u64, bool)>,
    pub password_routes: std::collections::BTreeSet<u64>,
    pub envelopes: Vec<Envelope>,
    pub peer: Peer,
    calls: Vec<Envelope>,
    came: Vec<(Option<u16>, Envelope)>,
    serial: u64,
    pub(crate) pending: std::collections::BTreeMap<u64, u16>,
    forwarding: Option<(u64, u64, u16)>,
    pub(crate) numbers: std::collections::BTreeMap<u64, crate::relay::Table<Option<u16>>>,
    pub(crate) completed: Vec<Envelope>,
    room: [usize; Class::ALL.len()],
    /// The streams whose next state would wait on the link this pass (`Link::busy`); none without a link.
    pub(crate) busy: std::collections::BTreeSet<Stream>,
    /// Host routes ended in this pass, each with what the app hears of its end (`end`, `finish`).
    ending: Vec<(u64, Option<Envelope>)>,
    /// Routes `finish` ended, for the parts' `route_ended` once what came on them has gone through them.
    ended: Vec<u64>,
    /// Host routes whose host said what no correct helper says (an answer whose objects do not read, a value a part
    /// refused: `fault`), each with why: the ssh part ends each at its next step (parts/ssh.rs), nothing else does.
    pub(crate) faulted: std::collections::BTreeMap<u64, String>,
    /// The client's pacing requests of this pass (chat.pace, chat.background, a chat object closed), for the reactor.
    #[cfg(feature = "local")]
    pub(crate) pace: Vec<crate::pacing::Pace>,
}

impl Out {
    /// Whether this shared link carries an echo-off pane.
    pub(crate) fn password(&self) -> bool { !self.password_routes.is_empty() }

    #[cfg(test)]
    pub(crate) fn test_budget(&mut self, lanes: &crate::udp::Lanes, now: u64) {
        for class in Class::ALL { self.room[class as usize] = lanes.budget(now, class); }
    }
    /// Room for everything in every class, for a part's tests on a link that never waits.
    #[cfg(test)]
    pub(crate) fn test_open_room(&mut self) { self.room = [usize::MAX; Class::ALL.len()]; }
    /// What a pass sends, for a part's tests: its routes' ends finished, then everything said.
    #[cfg(test)]
    pub(crate) fn test_take(&mut self) -> io::Result<Vec<Envelope>> { self.take() }
    /// The parts' own calls on host routes, for a part's tests.
    #[cfg(test)]
    pub(crate) fn test_calls(&mut self) -> Vec<Envelope> { std::mem::take(&mut self.calls) }
    /// Host `route` said what no correct helper says (`why`): it ends at the ssh part's next step, alone (never
    /// this helper, whose other routes and local terminals go on). The first reason is kept.
    pub(crate) fn fault(&mut self, route: u64, why: impl Into<String>) {
        if route != 0 { self.faulted.entry(route).or_insert_with(|| why.into()); }
    }

    /// Finish the forwarding boundary after parts have consumed or rebuilt whole values and results. Never an error
    /// from what a host sent: an answer whose objects do not read ends its route (`fault`), not this helper. What is
    /// larger than the link carries (`Peer::limit`, which its other end enforces by ending the link) never
    /// goes: a result becomes an error, a notification is dropped and logged.
    fn take(&mut self) -> io::Result<Vec<Envelope>> {
        // Routes that ended where no settle followed (a close's parts): their parts' lost answers are not looked at.
        self.finish();
        let mut envelopes = Vec::new();
        for envelope in std::mem::take(&mut self.envelopes) {
            match hosted(&envelope) {
                Some(route) => {
                    if let Some(table) = self.numbers.get_mut(&route) {
                        match table.receive(envelope) {
                            Ok(got) => envelopes.extend(got.into_iter().map(|(_, _, envelope)| envelope)),
                            Err(error) => self.fault(route, format!("the host's answer did not read: {error}")),
                        }
                    }
                }
                _ => envelopes.push(envelope),
            }
        }
        envelopes.append(&mut self.completed);
        if let Some(admitted) = &mut self.admitted {
            for envelope in &envelopes { if let Envelope::Result(r) = envelope && r.route == 0 { admitted.remove(&r.call); } }
        }
        envelopes.append(&mut self.refused);
        let limit = self.peer.limit();
        for envelope in &mut envelopes {
            let oversize = matches!(envelope, Envelope::Result(_)) && !fits(envelope, limit);
            if oversize && let Envelope::Result(result) = envelope {
                result.outcome = Outcome::Error(format!("too_large: the answer is larger than the link carries ({limit} bytes)"));
            }
        }
        // A notification that large is its object's error where its value has one, else its object's value told as
        // gone or empty, so the app's waiter is answered; only one no waiter waits for is dropped (logged).
        for envelope in &mut envelopes {
            if fits(envelope, limit) { continue }
            let Envelope::Notify(n) = &*envelope else { continue };
            match too_large(n, limit).filter(|replaced| fits(replaced, limit)) {
                Some(replaced) => *envelope = replaced,
                None => note!("dispatch-helper: notification {} of part {} on route {} is larger than the link carries ({limit} bytes); dropped", n.notify, n.part, n.route),
            }
        }
        envelopes.retain(|envelope| fits(envelope, limit));
        Ok(envelopes)
    }
    /// The caller of a part's queued request, while it is forwarded. App numbers never identify their owner.
    pub(crate) fn owner(&self, route: u64, call: u64) -> Option<u16> {
        self.forwarding.filter(|(r, c, _)| (*r, *c) == (route, call)).map(|(_, _, part)| part)
    }
    /// Encoded bytes this class may add before reading more data. Includes queued output and real transport pace;
    /// lower-priority envelopes do not consume a higher class's room. Zero before a link provides its allowance.
    pub fn budget(&self, class: Class) -> usize {
        allowance(self.envelopes.iter(), class, self.room[class as usize])
    }

    /// `open` on this pass's link: an `Out` no link filled has every state open.
    pub fn open(&self, route: u64, notify: &Notify) -> bool {
        open(&self.busy, route, notify)
    }

    pub fn envelope(&mut self, envelope: &Envelope) {
        if !crate::parts::permission::notified(&self.permissions, &self.objects, envelope) { return }
        if let Envelope::Cancel(c) = envelope && c.route == 0 { self.pending.remove(&c.call); }
        self.envelopes.push(envelope.clone());
    }

    /// A call of `part`'s own on host `route` (`command`, `params`): its number. Its result comes to that part's
    /// `heard`, not to the app.
    pub fn call(&mut self, route: u64, part: u16, command: u16, params: Vec<u8>) -> u64 {
        let call = if route == 0 { self.serial.checked_add(1) } else { crate::relay::RESERVED.checked_add(self.serial) }
            .expect("helper call numbers exhausted");
        self.serial = self.serial.checked_add(1).expect("helper call numbers exhausted");
        let envelope = Envelope::Call(messages::api::EnvelopeCall { route, call, part, command, params });
        if route == 0 {
            assert!(self.pending.insert(call, part).is_none(), "helper call number reused");
            self.envelope(&envelope);
        } else { self.calls.push(envelope); }
        call
    }

    /// `envelope` came from a host (on its route here): to `owner`'s `heard` first, in the order they came.
    pub(crate) fn came(&mut self, owner: Option<u16>, envelope: Envelope) {
        self.came.push((owner, envelope));
    }

    pub fn result(&mut self, route: u64, call: u64, outcome: Outcome) {
        if route == 0 && let Some(admitted) = &mut self.admitted {
            let Some((_, capability)) = admitted.get(&call) else { return };
            if self.envelopes.iter().any(|e| matches!(e, Envelope::Result(r) if (r.route, r.call) == (route, call))) { return }
            if !crate::parts::permission::permits(&self.permissions, capability) {
                return self.envelope(&Envelope::Result(EnvelopeResult { route, call, outcome: Outcome::Error("permission_denied: This SSH feature is disabled".into()) }));
            }
        }
        self.envelope(&Envelope::Result(EnvelopeResult { route, call, outcome }));
    }

    pub fn error(&mut self, route: u64, call: u64, why: impl Into<String>) {
        self.result(route, call, Outcome::Error(why.into()));
    }

    /// A part has already restricted this notification to its own viewer terminal.
    pub(crate) fn terminal(&mut self, route: u64, notify: &Notify) {
        let (part, id) = notify.id();
        self.envelopes.push(Envelope::Notify(messages::api::EnvelopeNotify { route, part, notify: id, data: notify.encoded() }));
    }

    pub fn notify(&mut self, route: u64, notify: &Notify) {
        self.envelope(&Self::notice(route, notify));
    }

    fn notice(route: u64, notify: &Notify) -> Envelope {
        let (part, id) = notify.id();
        Envelope::Notify(messages::api::EnvelopeNotify { route, part, notify: id, data: notify.encoded() })
    }

    /// Host `route` ends: its numbers go once what already came on it went through its parts (`finish`, when the pass
    /// settled); the app hears `ended` after that.
    pub(crate) fn end(&mut self, route: u64, ended: Option<&Notify>) {
        let ended = ended.map(|n| Self::notice(0, n)).filter(|e| crate::parts::permission::notified(&self.permissions, &self.objects, e));
        self.ending.push((route, ended));
    }

    /// The routes that ended: what came on each is heard, as it came and read with its numbers as `take` reads it, then
    /// its end, then each call still unanswered is answered lost (a part's through its `heard`); its numbers go.
    fn finish(&mut self) {
        for (route, ended) in std::mem::take(&mut self.ending) {
            self.ended.push(route);
            let came: Vec<_> = self.envelopes.extract_if(.., |e| hosted(e) == Some(route)).collect();
            let mut table = self.numbers.remove(&route).unwrap_or_default();
            // An answer whose objects do not read stays unanswered: lost.
            for envelope in came { if let Ok(got) = table.receive(envelope) { self.completed.extend(got.into_iter().map(|(_, _, e)| e)); } }
            self.completed.extend(ended);
            for (_, owner, envelope) in table.lost() {
                let Envelope::Result(result) = envelope else { unreachable!("lost answers results") };
                let envelope = Envelope::Result(EnvelopeResult { route, ..result });
                match owner.flatten() {
                    Some(part) => self.came(Some(part), envelope),
                    None => self.completed.push(envelope),
                }
            }
        }
    }

}

/// `local`: serves `peer` on `input` and `output` (`serve`); with a parent helper on ssh's channel, paced (`Paced`).
pub fn local(input: File, output: File, provider: Provider, peer: Peer) -> io::Result<()> {
    linked(record(), input, output, provider, peer)
}

/// A surface's link record (capture builds; nothing otherwise), numbered per surface of this process (the legacy System
/// owns its own file and expands %p privately). Its entry opens it before anything else it does (spec: "we need to start
/// them before we did any IO at all!").
#[cfg(feature = "frames")]
pub type Record = Recording;
#[cfg(not(feature = "frames"))]
pub type Record = ();

pub fn record() -> Record {
    #[cfg(feature = "frames")]
    {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let (name,next)=(std::process::id().to_string(),NEXT.fetch_add(1,std::sync::atomic::Ordering::Relaxed));
        Recording::open(&format!("link-{name}-{next}.rpl.zst"), &[("link", captures::Kind::FRAMES)])
    }
}

/// `local` on its `record`, opened first by its entry.
pub fn linked(record: Record, input: File, output: File, provider: Provider, peer: Peer) -> io::Result<()> {
    #[cfg_attr(not(feature = "frames"), allow(unused_mut))]
    let mut pipe = Pipe::serving(input, output, peer)?;
    #[cfg(feature = "frames")]
    { pipe.capture = record; }
    #[cfg(not(feature = "frames"))]
    let () = record;
    serve(pipe, provider, peer)
}

/// Serves `peer` on `link` until it ends (its end), with the parts (parts.rs; `provider`: the ssh transports of this
/// build). Ended by an error too, the parts close and the link is ended (over UDP the other side hears the bye).
pub fn serve(link: impl Link, provider: Provider, peer: Peer) -> io::Result<()> {
    serve_with_git(link,provider,peer,
        #[cfg(feature="local")]
        std::sync::Arc::new(parts::git::source::Native),
    )
}

/// The ordinary reactor and recording lifecycle, with an explicitly supplied physical Git provider.
pub fn serve_with_git(link: impl Link, provider: Provider, peer: Peer,
    #[cfg(feature="local")] git: std::sync::Arc<dyn parts::git::source::Io>,
) -> io::Result<()> {
    serve_on(|_,_|Ok(link),provider,peer,
        #[cfg(feature="local")] git,
    )
}

/// Select the recording before a link's constructor has any represented effects.
pub fn serve_on<L:Link>(build:impl FnOnce(&crate::tape::Tape,&crate::io::Inputs)->io::Result<L>,provider:Provider,peer:Peer,
    #[cfg(feature="local")] git:std::sync::Arc<dyn parts::git::source::Io>,
)->io::Result<()> {
    #[cfg(feature = "capture")]
    let mut recording = captures::record(|| crate::record::configured(peer)).flatten();
    // What its parts keep goes into its capture (record.rs), when it records.
    #[cfg(feature = "capture")]
    let tape = recording.as_ref().map(|r| r.tape.clone()).unwrap_or_default();
    #[cfg(not(feature = "capture"))]
    let tape = crate::tape::Tape::default();
    let start = std::time::Instant::now();
    #[cfg(feature="local")]
    let startup=crate::native::startup::Startup::new(tape.clone());
    #[cfg(feature="local")]
    let inputs=startup.inputs();
    #[cfg(not(feature="local"))]
    let inputs=crate::io::Inputs::new(tape.clone());
    let mut link=build(&tape,&inputs)?;
    link.taped(&tape,&inputs)?;
    #[cfg(feature="local")]
    let mut factory = parts::factory_on(provider,peer,parts::files::source::configured(&tape),tape.clone(),git,startup)?;
    #[cfg(not(feature="local"))]
    let mut factory = parts::factory_on(provider,peer,parts::files::source::configured(&tape),tape.clone(),inputs.clone())?;
    let mut reactor = Reactor::new(factory()?, peer);
    let served = pass(&mut link, &mut reactor, start,
        #[cfg(feature = "capture")]
        &mut recording,
    );
    // Ended by its link: at that receive (its clock and readiness, so a replay ends it where it ended).
    #[cfg_attr(not(feature = "capture"), allow(unused_variables))]
    let (now, linked) = match &served { Ok((now, linked)) => (*now, linked.clone()), Err(_) => (crate::io::ms(start), Vec::new()) };
    let now = drain(&mut link,&mut reactor,parts::Close::End,start,now,linked,&[],
        #[cfg(feature="capture")] &mut recording,
    )?;
    let output = reactor.end(now);
    #[cfg(feature = "capture")]
    if let Some(recording) = &mut recording {
        recording.push(&crate::record::Pass { now,stop:true,restart:false,closing:None,ready:Vec::new(),room:[0;Class::ALL.len()],busy:Vec::new(),rto:link.rto(),link:link.report(),linked:Vec::new(),failed:None,authorized_restart:false,authorized_at:None },&[],&output)?;
    }
    let sent = link.send(now, output);
    // Cleanup first, its link's end last: a UDP server answers its viewer's bye from there (user 19264). Its recording
    // ends after that: the bye it sent is in its capture, which a replay sends again.
    let finished = reactor.finish();
    link.end(now);
    #[cfg(feature = "capture")]
    if let Some(recording) = recording { let _ = captures::record(|| recording.finish()); }
    served.map(drop).and(sent).and(finished)
}

/// The helper's reactor (spec "Protocol"), stepped on its caller's clock. Live links provide descriptor readiness
/// and admission; a replay provides its recorded I/O readiness and jumps directly to the next deadline.
/// No waiting, clock reads or transport live here; parts retain their own I/O and state machines.
struct Reduction {
    call: u64,
    phase: parts::Reduction,
    failed: std::collections::BTreeSet<usize>,
    error: Option<String>,
}

struct Closing {
    reason: parts::Close,
    release: bool,
    done: std::collections::BTreeSet<usize>,
    error: Option<String>,
}

pub struct Reactor {
    parts: Vec<Box<dyn Part>>,
    out: Out,
    spans: Vec<(usize, usize)>,
    ended: bool,
    link: Option<messages::api::LocalLink>,
    reduction: Option<Reduction>,
    closing: Option<Closing>,
    /// The link's pacing of lazy notifications (crate::pacing); never over UDP.
    #[cfg(feature = "local")]
    pacing: crate::pacing::Pacing,
}

impl Reactor {
    /// Each host route's relay table's sizes (relay.rs `Table::sizes`), and the app's admitted calls, for tests.
    #[cfg(test)]
    pub(crate) fn test_tables(&self) -> (Vec<(u64, [usize; 4])>, usize) {
        (self.out.numbers.iter().map(|(route, table)| (*route, table.sizes())).collect(), self.out.admitted.as_ref().map_or(0, |calls| calls.len()))
    }
    pub fn new(parts: Vec<Box<dyn Part>>, peer: Peer) -> Self {
        let timing = parts.iter().find_map(|p| p.timing()).unwrap_or_default();
        let permissions = parts.iter().find_map(|p| p.permissions()).unwrap_or_default();
        Self { parts, out: Out { peer, timing, permissions, admitted: Some(Default::default()), ..Out::default() }, spans: Vec::new(), ended: false, link: None, reduction: None, closing: None, #[cfg(feature = "local")] pacing: Default::default() }
    }

    pub(crate) fn permissions(&mut self,grants:parts::permission::Grants){self.out.permissions=grants;}
    /// An authorized restart took the link over (`Link::authorized_restart`), onto the epoch `at` when the link names it.
    /// An epoch this connection's own `udp.open` was issued (a part's `issued`: the same principal, as a local taking a
    /// login's route over through it) keeps the connection's grant, narrowed to what it was when that call was admitted;
    /// any other (another login's discovery) starts with none (permission.rs `restarted`).
    pub fn restarted(&mut self, at: Option<(u16, u64)>) {
        let kept = at.and_then(|at| self.parts.iter_mut().find_map(|part| part.issued(at)));
        for part in &mut self.parts { part.restarted(kept.as_ref()); }
    }

    /// Replace client adapters, preserving the backend held by the factory. Old output belongs to the old client.
    pub fn reset(&mut self,now: u64,factory: &mut impl FnMut() -> io::Result<Vec<Box<dyn Part>>>) -> io::Result<()> {
        let peer = self.out.peer;
        let (done, _) = self.close(parts::Close::Reset,now,&[])?;
        if !done { return Err(io::Error::new(io::ErrorKind::WouldBlock,"client cleanup is still running")) }
        // Keep the closed adapters as the physical owner's drain path if replacement construction fails.
        let parts=factory()?;
        self.end(now);
        let finished=self.finish();
        *self = Self::new(parts,peer);
        finished
    }

    /// Descriptors for the next step; its readiness uses this order, even when an incoming call changes a part.
    /// Replay lists logical resources in exactly the live order, without polling their captured fd integers.
    pub fn descriptors(&mut self) -> Vec<(crate::io::Descriptor,bool,bool)> {
        let mut fds = Vec::new();
        self.spans = self.parts.iter_mut().map(|part| {
            let at = fds.len();
            fds.extend(part.descriptors());
            (at, fds.len())
        }).collect();
        fds
    }

    pub fn deadline(&mut self, now: u64) -> Option<u64> {
        // A route a host faulted ends at the next step.
        let parts = self.parts.iter().filter_map(|part| part.deadline(now)).chain((!self.out.faulted.is_empty()).then_some(now)).min();
        #[cfg(feature = "local")]
        let parts = parts.into_iter().chain(self.pacing.deadline()).min();
        parts
    }

    /// Explicitly enter/advance raw I/O replay. Live serving never calls this; strict replay stays strict.
    pub fn clock(&mut self, now: u64) -> Option<u64> {
        self.parts.iter_mut().filter_map(|part| part.clock(now)).min()
    }

    /// Transport facts used by the parts, in both serving and explicit-clock runs. The shared timing also carries
    /// settings back to the transport (for example low-power periods).
    pub fn network(&mut self, rto: Option<u64>, link: Option<messages::api::LocalLink>) -> crate::timing::Timing {
        self.out.timing.observe(rto);
        self.out.timing.observe_rtt(link.as_ref().and_then(|link| link.rtt).map(u64::from));
        self.link = link;
        self.out.timing.clone()
    }

    /// One pass: incoming calls, ready parts, then the parts' own host traffic. Output retains the parts' order;
    /// the link selects its priority queues just as in live serving. `budget` is encoded bytes by class.
    pub fn step(&mut self, now: u64, envelopes: Vec<Envelope>, ready: &[(bool, bool)], budget: impl Fn(Class) -> usize) -> io::Result<Vec<Envelope>> {
        assert!(!self.ended, "a closed reactor cannot step");
        assert_eq!(self.spans.len(), self.parts.len(), "list a reactor's descriptors before stepping it");
        self.listed(ready)?;
        if self.closing.is_some() && !envelopes.is_empty() { return Err(io::Error::new(io::ErrorKind::InvalidInput, "a closing reactor admits no requests")) }
        #[cfg(feature = "local")]
        let heard = !envelopes.is_empty();
        self.out.routes = self.parts.iter().flat_map(|p| p.routes()).collect();
        self.out.room = Class::ALL.map(budget);
        for envelope in envelopes { take(&mut self.parts, envelope, now, &mut self.out); }
        if self.out.debug { self.out.links = self.link.clone().into_iter().chain(self.parts.iter().flat_map(|p| p.links())).collect(); }
        for part in &mut self.parts { part.begin(); }
        for (part, &(at, end)) in self.parts.iter_mut().zip(&self.spans) {
            if let Err(error)=part.step(now, &ready[at..end], &mut self.out) {
                if let Some(closing)=&mut self.closing { closing.error.get_or_insert_with(||error.to_string()); }
                else { return Err(error) }
            }
        }
        if let Some((call, removed)) = self.parts.iter_mut().find_map(|part| part.reduction()) {
            let mut reduction=self.reduction.take().filter(|active| active.call==call).unwrap_or(Reduction {
                call,phase:parts::Reduction::Cancel,failed:Default::default(),error:None,
            });
            for phase in [parts::Reduction::Cancel,parts::Reduction::Release] {
                if phase!=reduction.phase { continue }
                let mut complete = true;
                for (index,part) in self.parts.iter_mut().enumerate() {
                    if reduction.failed.contains(&index) { continue }
                    match part.reduce(call, &removed, reduction.phase, now, &mut self.out) {
                        Ok(done) => complete &= done,
                        Err(error) => { reduction.failed.insert(index); reduction.error.get_or_insert_with(|| error.to_string()); }
                    }
                }
                if !complete { self.reduction=Some(reduction); break }
                if reduction.phase==parts::Reduction::Cancel {
                    reduction.phase=parts::Reduction::Release; reduction.failed.clear();
                } else {
                    let result=reduction.error.map_or(Ok(()),Err);
                    for part in &mut self.parts { part.reduced(call,result.clone(),now,&mut self.out); }
                    break
                }
            }
        } else { self.reduction=None; }
        for call in std::mem::take(&mut self.out.waiting){
            if self.parts.iter().find(|part|part.id()==call.part).is_some_and(|part|!part.ready(call.command,&call.params)){self.out.waiting.push_back(call);continue}
            if let Some(admitted)=&mut self.out.admitted{admitted.remove(&call.call);}
            take(&mut self.parts,Envelope::Call(call),now,&mut self.out);
        }
        settle(&mut self.parts, now, &mut self.out);
        self.out.busy.clear();
        let output = self.out.take()?;
        #[cfg(feature = "local")]
        let output = {
            let paces = std::mem::take(&mut self.out.pace);
            if self.out.peer == Peer::Udp { output } else { self.pacing.pass(now, heard, paces, output) }
        };
        Ok(output)
    }

    /// The streams whose next state would wait on the link (`Link::busy`), for the next step only.
    pub fn busy(&mut self, streams: std::collections::BTreeSet<Stream>) {
        self.out.busy = streams;
    }

    /// Seal admission, then drive cleanup on the same descriptor clock as normal requests.
    /// The first call has empty readiness; later calls use the descriptors returned by fds().
    pub fn close(&mut self, reason: parts::Close, now: u64, ready: &[(bool,bool)]) -> io::Result<(bool,Vec<Envelope>)> {
        assert!(!self.ended,"an ended reactor cannot close again");
        let promoted=reason==parts::Close::End && self.closing.as_ref().is_some_and(|closing|closing.reason==parts::Close::Reset);
        if promoted {
            let error=self.closing.take().unwrap().error;
            self.closing=Some(Closing { reason,release:false,done:Default::default(),error });
        }
        let first=self.closing.is_none() || promoted;
        if first{for call in std::mem::take(&mut self.out.waiting){self.out.error(0,call.call,"cancelled: the helper closed before the request ran");}}
        if self.closing.is_none() { self.closing=Some(Closing { reason,release:false,done:Default::default(),error:None }); }
        let owner=self.closing.as_ref().unwrap().reason;
        if owner!=reason { return Err(io::Error::new(io::ErrorKind::InvalidInput,format!("a close keeps its owner: {owner:?} cleanup is running, not {reason:?}"))) }
        if self.closing.as_ref().is_some_and(|closing|closing.release && closing.done.len()==self.parts.len()) { return Ok((true,Vec::new())) }
        if !first { self.listed(ready)?; }
        let mut output=if first { Vec::new() } else {
            match self.step(now,Vec::new(),ready,|_|usize::MAX) {
                Ok(output)=>output,
                Err(error)=>{self.closing.as_mut().unwrap().error.get_or_insert_with(||error.to_string());Vec::new()},
            }
        };
        let closing=self.closing.as_mut().unwrap();
        for release in [false,true] {
            if release!=closing.release { continue }
            for (index,part) in self.parts.iter_mut().enumerate() {
                if closing.done.contains(&index) { continue }
                let result=if release {part.release(reason,now,&mut self.out)} else {part.close(reason,now,&mut self.out)};
                match result {
                    Ok(true)=>{closing.done.insert(index);},
                    Ok(false)=>{},
                    Err(error)=>{closing.done.insert(index);closing.error.get_or_insert_with(||error.to_string());},
                }
            }
            if closing.done.len()!=self.parts.len() { break }
            if !release {closing.release=true;closing.done.clear();}
        }
        let done=closing.release && closing.done.len()==self.parts.len();
        output.extend(self.out.take()?);
        // What pacing held goes before the close's own output: nothing is left behind.
        #[cfg(feature = "local")]
        { let mut held = self.pacing.pass(now, false, vec![crate::pacing::Pace::Interval(0)], Vec::new()); held.append(&mut output); output = held; }
        Ok((done,output))
    }

    /// A running cleanup: its phase ("close", then "release") and the ids of the parts it still waits on.
    pub fn progress(&self) -> Option<(&'static str,Vec<u16>)> {
        let closing=self.closing.as_ref()?;
        Some((if closing.release {"release"} else {"close"},self.parts.iter().enumerate().filter_map(|(index,part)|(!closing.done.contains(&index)).then_some(part.id())).collect()))
    }

    /// Readiness (a live wait's, or a replay's from each descriptor's own stream) covers exactly the descriptors listed last.
    fn listed(&self, ready: &[(bool,bool)]) -> io::Result<()> {
        let listed=self.spans.last().map_or(0,|span|span.1);
        if ready.len()==listed { return Ok(()) }
        Err(io::Error::new(io::ErrorKind::InvalidInput,format!("readiness for {} descriptors, the reactor lists {listed}",ready.len())))
    }

    /// Closes every part once, including after a failed step, and returns any final output.
    pub fn end(&mut self, now: u64) -> Vec<Envelope> {
        assert!(!self.ended, "a reactor ends once");
        if self.closing.is_none() {
            let (done,output)=self.close(parts::Close::End,now,&[]).expect("close output is valid");
            self.out.envelopes.extend(output);
            assert!(done,"asynchronous owners must close before end");
        }
        assert!(self.closing.as_ref().is_some_and(|closing|closing.release && closing.done.len()==self.parts.len()),"physical cleanup must finish before end");
        self.ended = true;
        self.parts.iter_mut().for_each(|part| part.end(now));
        self.out.take().expect("final part output has valid forwarding references")
    }

    /// Ends a reactor nested in a part (a view the helper serves inside itself) whose close failed or did not finish:
    /// every part's `end` runs once, what it says is dropped, and nothing asserts, since that nested reactor's end must
    /// never end the helper around it.
    pub(crate) fn abandon(&mut self, now: u64) {
        if self.ended { return }
        self.ended = true;
        self.parts.iter_mut().for_each(|part| part.end(now));
        let _ = self.out.take();
    }

    pub fn finish(&self) -> io::Result<()> {
        if let Some(error)=self.closing.as_ref().and_then(|closing|closing.error.as_ref()) { return Err(io::Error::other(error.clone())) }
        self.parts.iter().try_for_each(|part| part.certify())
    }
}

/// Cleanup uses the same recorded descriptor clock as live work, before replacing or dropping its owners.
fn drain(link: &mut impl Link, reactor: &mut Reactor, reason: parts::Close, start: std::time::Instant,
    mut now: u64, linked: Vec<(bool,bool)>, input: &[Envelope],
    #[cfg(feature="capture")] recording: &mut Option<crate::record::Recorder<File>>,
) -> io::Result<u64> {
    let mut first=true;
    let mut error=None;
    #[cfg(feature="capture")]
    let mut observed=None;
    for _ in 0.. {
        let ready=if first { Vec::new() } else {
            let fds=reactor.descriptors();
            let wait=reactor.deadline(now).map(|deadline|deadline.saturating_sub(now));
            let ready=crate::io::wait_on(&fds.iter().map(|(fd,r,w)|Ok((fd.host()?,*r,*w))).collect::<io::Result<Vec<_>>>()?,wait);
            now=crate::io::ms(start);
            ready
        };
        let (done,output)=reactor.close(reason,now,&ready)?;
        #[cfg(feature="capture")]
        if let Some(recording)=recording {
            let progress=reactor.progress().expect("close has started");
            if observed.as_ref()!=Some(&progress){
                recording.progress=Some(crate::value::map(vec![("phase",crate::value::text(progress.0)),
                    ("pending",crate::value::list(progress.1.iter().map(|id|crate::value::unsigned((*id).into())).collect()))]));
                observed=Some(progress);
            }
            if let Err(failure)=recording.push(&crate::record::Pass { now,stop:false,restart:false,closing:Some(reason),
                ready,room:[0;Class::ALL.len()],busy:Vec::new(),rto:link.rto(),link:link.report(),linked:if first {linked.clone()} else {Vec::new()},failed:None,authorized_restart:false,authorized_at:None },
                if first {input} else {&[]},&output) { error.get_or_insert(failure); }
        }
        if reason==parts::Close::End { if let Err(failure)=link.send(now,output) { error.get_or_insert(failure); } }
        #[cfg(feature="capture")]
        if let Some(recording)=recording { recording.flush(); recording.tape.passed(); }
        first=false;
        if done {
            if let Some(error)=error { reactor.closing.as_mut().unwrap().error.get_or_insert_with(||error.to_string()); }
            return Ok(now)
        }
    }
    unreachable!("cleanup ends when its physical owners finish")
}

/// The serve loop, until the link ends (when, and its readiness then) or fails.
fn pass(link: &mut impl Link, reactor: &mut Reactor, start: std::time::Instant,
    #[cfg(feature = "capture")] recording: &mut Option<crate::record::Recorder<File>>,
) -> io::Result<(u64, Vec<(bool, bool)>)> {
    for _ in 0.. {
        let now = crate::io::ms(start);
        let timing = reactor.network(link.rto(),link.report());
        link.timing(&timing);
        let mut fds=link.descriptors();
        let mine = fds.len();
        fds.extend(reactor.descriptors());
        let wait = [link.deadline(now), reactor.deadline(now)].into_iter().flatten().min();
        let ready = crate::io::wait_on(&fds.iter().map(|(fd,r,w)|Ok((fd.host()?,*r,*w))).collect::<io::Result<Vec<_>>>()?, wait.map(|d| d.saturating_sub(now)));
        let now = crate::io::ms(start);
        let linked = ready[..mine].to_vec();
        let Some(envelopes) = link.receive(now, &linked)? else { return Ok((now, linked)) };
        // Spec "Server over server": a viewer's new epoch under the same key is a reconnect. Its lanes start again
        // (udp.rs), the session's parts and objects stay; the receiver syncs again (spec "State machines"). Only a new
        // server process starts fresh.
        let restart = link.restarted();
        let authorized_restart = link.authorized_restart();
        // Which epoch took over decides what the grant becomes (`Reactor::restarted`); taped with the pass.
        let authorized_at = if authorized_restart { link.epoch() } else { None };
        if authorized_restart { reactor.restarted(authorized_at); }
        let ready = &ready[mine..];
        let (rto,report) = (link.rto(),link.report());
        reactor.network(rto,report.clone());
        let room = Class::ALL.map(|class|link.budget(now,class));
        let busy = link.busy();
        reactor.busy(busy.clone());
        #[cfg(feature = "capture")]
        let input = envelopes.clone();
        let stepped = reactor.step(now, envelopes, ready, |class| room[class as usize]);
        // A failed step is still its pass (its rows are drained with it), so a replay meets the same failure there.
        #[cfg(feature = "capture")]
        if let Some(recording) = recording {
            recording.push(&crate::record::Pass { now,stop:false,restart,closing:None,ready:ready.to_vec(),room,busy:busy.into_iter().collect(),rto,link:report,linked,
                failed:stepped.as_ref().err().map(ToString::to_string),authorized_restart,authorized_at },&input,stepped.as_deref().unwrap_or_default())?;
        }
        link.password(reactor.out.password());
        let sent = link.send(now, stepped?);
        #[cfg(feature="capture")]
        if let Some(recording)=recording { recording.flush(); recording.tape.passed(); }
        sent?;
    }
    unreachable!("the serve loop ends with its link")
}

/// One of the app's envelopes: a call on route 0 to its part (`Unsupported` without one), a cancel to the part whose
/// call it is; on a host's route, to the part serving it (a call on a route nobody serves: an error). The app answers
/// its own questions too: their answers return only to the part that asked.
fn take(parts: &mut [Box<dyn Part>], envelope: Envelope, now: u64, out: &mut Out) {
    if let Envelope::Call(call) = &envelope {
        // The app's own on route 0, or the calls open on the host's route: each route its own budget.
        let (pending, limit) = if call.route == 0 { (out.admitted.as_ref().map_or(0, |calls| calls.len()), out.limits.pending) }
            else { (out.numbers.get(&call.route).map_or(0, crate::relay::Table::pending_count), out.limits.route) };
        let refusal = if call.route == 0 && out.admitted.as_ref().is_some_and(|calls| calls.contains_key(&call.call)) {
            Some("busy: this request number is already open on this connection".into())
        } else if pending >= limit {
            Some(format!("busy: {pending} requests are open on this connection; this one did not run"))
        } else if call.route == 0 && parts.iter().any(|part| part.id() == call.part && part.new_object(call.command, &call.params)) {
            let objects = parts.iter().map(|part| part.objects()).sum::<usize>();
            (objects >= out.limits.objects).then(|| format!("busy: {objects} state objects are open on this connection; this one did not open"))
        } else { None };
        if let Some(why) = refusal {
            out.refused.push(Envelope::Result(EnvelopeResult { route: call.route, call: call.call, outcome: Outcome::Error(why) }));
            return;
        }
    }
    use messages::api::{Command, command::Files};
    // A files object the call opens or closes, and whether it is an attachment's read.
    let files = match &envelope { Envelope::Call(c) if c.route == 0 => match Command::read(c.part, c.command, &c.params) {
        Some(Command::Files(Files::Read(p))) => Some((p.object, parts.iter().any(|part| part.attachment(&p.path)))),
        Some(Command::Files(Files::Open(p))) => Some((p.object, false)),
        Some(Command::Files(Files::Close(p))) => Some((p.object, false)),
        _ => None,
    }, _ => None };
    let (capability, unowned) = if let Envelope::Call(c) = &envelope && c.route == 0 {
        let owned = parts.iter().any(|part| part.id() == c.part && (part.owns_release(c.command, &c.params) || part.owns_terminal(c.command, &c.params)));
        (Some(if owned { "" } else { crate::parts::permission::capability(c.part, c.command, &c.params, files.is_some_and(|(_, attachment)| attachment)) }),
            !owned && crate::parts::permission::release(c.part, c.command, &c.params))
    } else { (None, false) };
    if let Envelope::Call(c) = &envelope && c.route == 0 && let Some(admitted) = &mut out.admitted {
        admitted.insert(c.call, (c.part, capability.expect("a local call has a capability")));
    }
    match envelope {
        // The app's own helper (no grant set) is unrestricted; a granted client closes only what it owns.
        Envelope::Call(c) if c.route == 0 && out.permissions.borrow().is_some()
            && crate::parts::permission::local_file_operation(c.part, c.command) =>
            out.error(0, c.call, "permission_denied: local file management only"),
        Envelope::Call(c) if unowned && out.permissions.borrow().is_some() => out.error(0, c.call, "permission_denied: this connection does not own that object"),
        Envelope::Call(c) if c.route == 0 && !crate::parts::permission::permits(&out.permissions, capability.expect("a local call has a capability")) => out.error(0, c.call, "permission_denied: This SSH feature is disabled"),
        Envelope::Call(c) if c.route == 0 => match parts.iter_mut().find(|p| p.id() == c.part) {
            Some(part) if !part.ready(c.command,&c.params)=>{out.waiting.push_back(c);},
            Some(part) => {
                part.call(c.call, c.command, &c.params, now, out);
                // The whole queue, not what came after the call: a part may drop envelopes queued before it while it
                // answers (a grant change, a closed object), and a call number is one call's on route 0.
                let rejected = out.envelopes.iter().any(|e| matches!(e, Envelope::Result(r) if r.route == 0 && r.call == c.call && !matches!(r.outcome, Outcome::Ok(_))));
                // A files object an attachment's read opens is heard under that read's capability, one a read the part
                // owns opens (an image a view shows) with none; any other accepted open or close of it ends that.
                if !rejected && let Some((object, attachment)) = files {
                    if attachment || capability == Some("") { out.objects.insert((c.part, object), capability.expect("a local call has a capability")); }
                    else { out.objects.remove(&(c.part, object)); }
                }
            }
            None => out.result(0, c.call, Outcome::Unsupported),
        },
        Envelope::Cancel(c) if c.route == 0 => {if let Some(at)=out.waiting.iter().position(|call|call.call==c.call){out.waiting.remove(at);out.error(0,c.call,"cancelled")}else{drop(parts.iter_mut().any(|p| p.cancel(c.call, now, out)))}},
        Envelope::Call(c) if !crate::parts::permission::permits(&out.permissions, messages::api::permission_capability_names::SHELL_LIFECYCLE) => {
            out.error(c.route, c.call, "permission_denied: This SSH feature is disabled");
        }
        envelope @ (Envelope::Call(_) | Envelope::Cancel(_)) => {
            let route = route(&envelope).expect("a call or cancel has its route");
            let original = match &envelope { Envelope::Call(c) => c.call, Envelope::Cancel(c) => c.call, _ => unreachable!() };
            let forwarded = out.numbers.entry(route).or_default().send(0, None, envelope);
            match forwarded {
                Ok(Some(envelope)) => if let Some(Envelope::Call(c)) = relay(parts, envelope, now, out) {
                    let error = Envelope::Result(EnvelopeResult { route, call: c.call, outcome: Outcome::Error(format!("route {route} is not open")) });
                    out.came(None, error);
                },
                Ok(None) => {},
                Err(error) => out.completed.push(Envelope::Result(EnvelopeResult { route, call: original, outcome: Outcome::Error(error.to_string()) })),
            }
        }
        Envelope::Result(result) if result.route == 0 => {
            if let Some(part) = out.pending.remove(&result.call) { out.came(Some(part), Envelope::Result(result)); }
        }
        Envelope::Result(_) | Envelope::Notify(_) | Envelope::Unknown(..) => {}
    }
    let revoked: Vec<_> = out.admitted.iter().flat_map(|calls| calls.iter()).filter(|(_, (_, cap))| !crate::parts::permission::permits(&out.permissions, cap)).map(|(call, (part, _))| (*call, *part)).collect();
    for (call, part) in revoked {
        out.envelopes.retain(|e| !matches!(e, Envelope::Result(r) if r.route == 0 && r.call == call));
        out.error(0, call, "permission_denied: This SSH feature is disabled");
        out.admitted.as_mut().expect("revoked calls are admitted").remove(&call);
        out.waiting.retain(|waiting|waiting.call!=call);
        if let Some(part) = parts.iter_mut().find(|p| p.id() == part) { part.cancel(call, now, out); }
    }
}

/// A call or cancel on a host's route to the part serving that route; none takes it: it comes back.
fn relay(parts: &mut [Box<dyn Part>], envelope: Envelope, now: u64, out: &mut Out) -> Option<Envelope> {
    parts.iter_mut().try_fold(envelope, |envelope, part| part.relay(envelope, now, out).ok_or(())).ok()
}

/// After a pass: what came from hosts goes through the part that owns it (`Part::heard`), then to the app; the parts'
/// own calls on hosts' routes are relayed (one on a route nobody serves comes back to its part as an error), until
/// neither is left.
fn settle(parts: &mut [Box<dyn Part>], now: u64, out: &mut Out) {
    for _ in 0.. {
        if out.calls.is_empty() && out.came.is_empty() {
            // Ended routes once all that came went through its parts; their parts' lost answers come next.
            if out.ending.is_empty() {
                // Nothing more comes on them: each part lets go of what it kept for them.
                for route in std::mem::take(&mut out.ended) { parts.iter_mut().for_each(|part| part.route_ended(route)); }
                break
            }
            out.finish();
            continue;
        }
        for call in std::mem::take(&mut out.calls) {
            if let Envelope::Call(c) = &call { out.forwarding = Some((c.route, c.call, c.part)); }
            if let Some(Envelope::Call(c)) = relay(parts, call, now, out) {
                let outcome = Outcome::Error(format!("route {} is not open", c.route));
                out.came(Some(c.part), Envelope::Result(EnvelopeResult { route: c.route, call: c.call, outcome }));
            }
            out.forwarding = None;
        }
        for (owner, envelope) in std::mem::take(&mut out.came) {
            let from = route(&envelope);
            let part = owner.and_then(|id| parts.iter_mut().find(|p| p.id() == id));
            let mut passed = match (part, from) {
                (Some(part), Some(route)) => part.heard(route, envelope, now, out),
                _ => vec![envelope],
            };
            // A host speaks for itself and the hosts behind it: what came on its route (stamped where its link was read,
            // parts/ssh.rs `hosted`) gives the app notices on that route only, whatever a part made of it (a stats send
            // in pieces frames notices of its own), and never a journal row: system.row is the app's own journal's (a
            // replay's, its ticket the app's: it names no route), which no host has to give.
            if let Some(from) = from.filter(|from| *from != 0) {
                passed.retain(|e| !matches!(e, Envelope::Notify(n) if n.route != from || n.part == commands::SystemOpen::PART || owner.is_some_and(|id| n.part != id)));
            }
            out.envelopes.extend(passed);
        }
    }
}

/// The C entry: the helper in this process (or a replay's peer: helper/linked), served on its own thread over a
/// socket pair; why it ended, when it failed. Declared in `helper/protocol/swift/Sources/CDispatchHelper/dispatch_helper.h`.
pub struct Entry {
    app: UnixStream,
    threads: Vec<JoinHandle<()>>,
    failed: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    #[cfg(feature="capture")]
    observer: std::sync::Arc<std::sync::Mutex<Option<Observer>>>,
    #[cfg(feature="capture")]
    observed:std::sync::Mutex<Option<Observation>>,
    capture:Option<u64>,
}

#[cfg(feature="capture")]
#[derive(Clone)]
struct Observation { writer:std::sync::Arc<std::sync::Mutex<Option<Observer>>>,source:u64,epoch:u64 }
#[cfg(feature="capture")]
impl Observation {
    fn record(&self,operation:u32,value:i64,bytes:&[u8])->bool {
        let mut writer=self.writer.lock().unwrap();let Some(observer)=writer.as_mut()else{return false};
        match observer.observe(self.source,self.epoch,operation,value,bytes){Ok(())=>true,Err(error)=>{observer.failed.get_or_insert_with(||error.to_string());false}}
    }
}

// Capture-only observations belong to this recorder Entry, independently of its business children.
// Read frames here are the app's complete send attempts, before the OS write, so typed masking knows each
// response's command. Owners records retain actual written prefixes/errors separately; these are not RAW inputs.
#[cfg(feature="capture")]
struct Observed { epoch:u64, buffers:[Vec<u8>;2], writing:u64, eof:bool, exit:bool, closed:bool }
#[cfg(feature="capture")]
struct Observer {
    writer:captures::Writer<File>,start:std::time::Instant,name:Vec<u8>,
    sources:std::collections::BTreeMap<u64,Observed>,failed:Option<String>,
}
#[cfg(feature="capture")]
impl Observer {
    fn new(pattern:&std::path::Path)->io::Result<Self>{
        use std::os::unix::ffi::OsStrExt;
        let name=pattern.file_name().ok_or_else(||io::Error::other("capture has no file name"))?.as_bytes().to_vec();
        let mut writer=captures::Writer::new(captures::file(&pattern.with_file_name("observed-app.rpl.zst"))?)?;
        writer.push(&captures::Entry{stream:"owners".into(),clock:0,event:captures::Event::Open(captures::Open{kind:captures::Kind::RECORDS,name:name.clone(),pid:Some(std::process::id())}),error:None})?;
        Ok(Self{writer,start:std::time::Instant::now(),name,sources:Default::default(),failed:None})
    }
    fn observe(&mut self,source:u64,epoch:u64,operation:u32,value:i64,bytes:&[u8])->io::Result<()>{
        use captures::{Entry,Event,Open,Kind};
        if let Some(error)=&self.failed{return Err(io::Error::other(error.clone()))}
        let now=u64::try_from(self.start.elapsed().as_nanos()).map_err(|_|io::Error::other("observation clock exhausted"))?;
        let stream=format!("source/{source}");
        if operation<=1{
            if self.sources.contains_key(&source)||!bytes.is_empty()||(operation==0&&value<=0){return Err(io::Error::other("duplicate or invalid observed source"))}
            self.writer.push(&Entry{stream:stream.clone(),clock:now,event:Event::Open(Open{kind:Kind::FRAMES,name:self.name.clone(),pid:if operation==0{Some(u32::try_from(value).map_err(|_|io::ErrorKind::InvalidInput)?)}else{None}}),error:None})?;
            self.sources.insert(source,Observed{epoch,buffers:Default::default(),writing:0,eof:false,exit:false,closed:false});
        }
        let owner=self.sources.get_mut(&source).ok_or_else(||io::Error::other("unknown observed source"))?;
        if owner.epoch!=epoch||owner.closed{return Err(io::Error::other("stale or ended observed source"))}
        let op=match operation{
            0=>"process",1=>"linked",
            2|8=>{
                if owner.eof&&operation==2{return Err(io::Error::other("read after observed EOF"))}
                if operation==8&&owner.writing!=0{return Err(io::Error::other("overlapping observed send attempts"))}
                let incoming=operation==8;let buffer=&mut owner.buffers[usize::from(incoming)];
                buffer.extend_from_slice(bytes);let before=buffer.clone();let _=envelopes(buffer)?;
                if incoming&&!buffer.is_empty(){return Err(io::Error::other("send attempt is not whole frames"))}
                self.writer.frames(&stream,now,incoming,&before[..before.len()-buffer.len()])?;
                if incoming{
                    owner.writing=bytes.len() as u64;
                    let args=crate::value::map(vec![("source",crate::value::unsigned(source)),("epoch",crate::value::unsigned(epoch)),("value",crate::value::unsigned(owner.writing))]).encoded();
                    self.writer.push(&Entry{stream:"owners".into(),clock:now,event:Event::Record("attempt".into(),args,Vec::new()),error:None})?;
                }
                return Ok(())
            }
            3=>{let count=u64::try_from(value).map_err(|_|io::ErrorKind::InvalidInput)?;if !bytes.is_empty()||count==0||count>owner.writing{return Err(io::Error::other("invalid observed write prefix"))}owner.writing-=count;"written"}
            9=>{if !bytes.is_empty(){return Err(io::ErrorKind::InvalidInput.into())}owner.writing=0;"write.error"}
            4=>{if owner.eof||!bytes.is_empty(){return Err(io::Error::other("duplicate observed EOF"))}owner.eof=true;"eof"}
            5|6|7=>{if owner.exit||!bytes.is_empty(){return Err(io::Error::other("duplicate observed owner exit"))}owner.exit=true;match operation{5=>"exit",6=>"signal",_=>"closed"}}
            10=>return Err(io::Error::from_raw_os_error(i32::try_from(value).map_err(|_|io::ErrorKind::InvalidInput)?)),
            _=>return Err(io::ErrorKind::InvalidInput.into()),
        };
        let args=crate::value::map(vec![("source",crate::value::unsigned(source)),("epoch",crate::value::unsigned(epoch)),("value",crate::value::signed(value))]).encoded();
        self.writer.push(&Entry{stream:"owners".into(),clock:now,event:Event::Record(op.into(),args,Vec::new()),error:None})?;
        if owner.eof&&owner.exit&&owner.writing==0{
            if owner.buffers.iter().any(|buffer|!buffer.is_empty()){return Err(io::Error::new(io::ErrorKind::UnexpectedEof,"observed protocol frame is incomplete"))}
            self.writer.push(&Entry{stream,clock:now,event:Event::Close,error:None})?;owner.closed=true;
        }
        Ok(())
    }
    fn finish(self)->io::Result<()>{
        if let Some(error)=self.failed{let _=self.writer.invalid(&error);return Err(io::Error::other(error))}
        if self.sources.values().any(|source|!source.closed){let _=self.writer.invalid("observed source has not ended");return Err(io::Error::other("observed source has not ended"))}
        let mut writer=self.writer;let clock=u64::try_from(self.start.elapsed().as_nanos()).map_err(|_|io::Error::other("observation clock exhausted"))?;
        writer.push(&captures::Entry{stream:"owners".into(),clock,event:captures::Event::Close,error:None})?;
        writer.finish().map(drop)
    }
}

/// Capture-only System recorder; it has no business parts or discovery/PTY owner.
/// # Safety
/// The same callback/context/capture lifetime contract as dispatch_helper_open.
#[cfg(feature="capture")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispatch_helper_journal_open(receive:extern "C" fn(*mut c_void,*const u8,usize),context:*mut c_void,capture:*const std::ffi::c_char)->*mut Entry{
    if capture.is_null(){return std::ptr::null_mut()}
    use std::os::unix::ffi::OsStrExt;
    let pattern=std::path::Path::new(std::ffi::OsStr::from_bytes(unsafe{std::ffi::CStr::from_ptr(capture)}.to_bytes()));
    let entry=unsafe{entry_for(receive,context,capture,Provider::default(),Peer::Journal)};
    if entry.is_null(){return entry}
    match Observer::new(pattern){
        Ok(observer)=>{unsafe{*(*entry).observer.lock().unwrap()=Some(observer)};entry}
        Err(error)=>{unsafe{(*entry).failed.lock().unwrap().get_or_insert_with(||error.to_string());dispatch_helper_close(entry,std::ptr::null_mut(),0)};std::ptr::null_mut()}
    }
}

/// An actual transport observation. Operations: process/linked open, read/write, EOF, exit/signal/linked close.
/// # Safety
/// Entry remains open; bytes contains size bytes. One source/epoch is bound before any of its transport callbacks.
#[cfg(feature="capture")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispatch_helper_observe(entry:*mut Entry,source:u64,epoch:u64,operation:u32,value:i64,bytes:*const u8,size:usize,owner:*mut Entry)->i32{
    let entry=unsafe{&*entry};let bytes=if size==0{&[]}else{unsafe{std::slice::from_raw_parts(bytes,size)}};
    let observed=Observation{writer:entry.observer.clone(),source,epoch};
    if !owner.is_null(){
        if operation!=1||!bytes.is_empty(){return -1}
        let owner=unsafe{&*owner};let Some(identity)=owner.capture else{return -1};
        let Ok(identity)=i64::try_from(identity)else{return -1};
        let mut held=owner.observed.lock().unwrap();
        if held.is_some()||!observed.record(operation,identity,bytes){return -1}
        *held=Some(observed);return 0
    }
    if observed.record(operation,value,bytes){0}else{-1}
}

/// The app's context pointer, handed to the thread that calls the app back.
struct Context(*mut c_void);
// SAFETY: the app's callback takes it on the reader thread, as the C entry documents.
unsafe impl Send for Context {}

/// Starts the helper; `receive(context, bytes, size)` gets what it writes, on a thread of its own, then once
/// `(context, NULL, 0)` when it ended; it records under `capture` (a case's pattern, NUL-terminated; NULL: none).
/// Null when it could not start. Without local processes there is no ssh here: the build that links the helper (with
/// its ssh transport, `entry`) defines it.
///
/// # Safety
/// `capture` is NULL or NUL-terminated.
#[cfg(feature = "local")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispatch_helper_open(receive: extern "C" fn(*mut c_void, *const u8, usize), context: *mut c_void, capture: *const std::ffi::c_char) -> *mut Entry {
    // SAFETY: the caller's contract above.
    unsafe { entry(receive, context, capture, crate::ssh::Provider::default()) }
}

/// `dispatch_helper_open` with `provider`, ssh.open's transports of the build.
///
/// # Safety
/// `capture` is NULL or NUL-terminated.
pub unsafe fn entry(receive: extern "C" fn(*mut c_void, *const u8, usize), context: *mut c_void, capture: *const std::ffi::c_char, provider: Provider) -> *mut Entry {
    unsafe { entry_for(receive,context,capture,provider,Peer::App) }
}

unsafe fn entry_for(receive: extern "C" fn(*mut c_void, *const u8, usize), context: *mut c_void, capture: *const std::ffi::c_char, provider: Provider,peer:Peer)->*mut Entry {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: the caller's contract above.
    let pattern = (!capture.is_null()).then(|| std::ffi::OsStr::from_bytes(unsafe { std::ffi::CStr::from_ptr(capture) }.to_bytes()).to_owned());
    static ENTRIES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let identity=ENTRIES.fetch_add(1,std::sync::atomic::Ordering::Relaxed);
    let name=format!("{}.{identity}",std::process::id());
    {
        let mut linked=LINKED.lock().unwrap();
        if let Some(linked)=linked.as_mut(){
            if linked.pattern!=pattern{return std::ptr::null_mut()}
            linked.entries.insert(identity);
        }else{*linked=Some(Linked{pattern,entries:std::collections::BTreeSet::from([identity])})}
    }
    #[cfg(feature="frames")]
    let record=Recording::open(&format!("link-{name}-0.rpl.zst"),&[("link",captures::Kind::FRAMES)]);
    #[cfg(not(feature="frames"))]
    let record=();
    let entry=serving(receive,context,move|input,output|linked(record,input,output,provider,peer));
    if entry.is_null(){release_capture(identity)}else{unsafe{(*entry).capture=Some(identity)}}
    entry
}

fn release_capture(identity:u64){
    let mut linked=LINKED.lock().unwrap();
    if let Some(held)=linked.as_mut(){held.entries.remove(&identity);if held.entries.is_empty(){*linked=None}}
}

/// Serves the app on a thread of its own over a socket pair (`serve` its end's input and output); `receive(context,
/// bytes, size)` gets what that end writes, on another thread, then once `(context, NULL, 0)` when it ended. Null when
/// it could not start.
pub fn serving(receive: extern "C" fn(*mut c_void, *const u8, usize), context: *mut c_void, serve: impl FnOnce(File, File) -> io::Result<()> + Send + 'static) -> *mut Entry {
    // The helper's writes to a peer that left fail (EPIPE) as in its own process, where Rust's runtime ignores SIGPIPE;
    // the app's process (the iPhone's: no processes, so no child inherits it) would end on the first one.
    // SAFETY: SIGPIPE (13) to SIG_IGN (1); only the disposition of a signal nothing here handles changes.
    unsafe { signal(13, 1) };
    let open = || -> io::Result<Entry> {
        // A start in the app's process: the transport is read anew for it (relay.rs `Mode`).
        crate::relay::Mode::start()?;
        let (app, helper) = UnixStream::pair()?;
        #[cfg(target_vendor = "apple")]
        nosigpipe(app.as_raw_fd())?;
        // Its end: the link ends when `serve` does, whatever of it still holds the helper's descriptors (a reader thread).
        let (input, output, end) = (File::from(OwnedFd::from(helper.try_clone()?)), File::from(OwnedFd::from(helper.try_clone()?)), helper);
        let mut reader = app.try_clone()?;
        let context = Context(context);
        let failed = std::sync::Arc::new(std::sync::Mutex::new(None));
        let why = failed.clone();
        let threads = vec![
            std::thread::Builder::new().name("surface".into()).spawn(move || {
                *why.lock().unwrap() = serve(input, output).err().map(|e| e.to_string());
                let _ = end.shutdown(std::net::Shutdown::Both);
            })?,
            std::thread::Builder::new().name("surface-reader".into()).spawn(move || {
                let context = context;
                let mut chunk = vec![0; 1 << 16];
                for _ in 0.. {
                    match reader.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(count) => receive(context.0, chunk.as_ptr(), count),
                    }
                }
                receive(context.0, std::ptr::null(), 0);
            })?,
        ];
        Ok(Entry { app, threads, failed, #[cfg(feature="capture")] observer:std::sync::Arc::new(std::sync::Mutex::new(None)), #[cfg(feature="capture")] observed:std::sync::Mutex::new(None), capture:None })
    };
    open().map_or(std::ptr::null_mut(), |entry| Box::into_raw(Box::new(entry)))
}

/// Sends the app's envelopes (`size` bytes at `bytes`) to the helper; 0, or -1 when it ended.
///
/// # Safety
/// `entry` is from `dispatch_helper_open`, not closed; `bytes` holds `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispatch_helper_send(entry: *mut Entry, bytes: *const u8, size: usize) -> i32 {
    // SAFETY: the caller's contract above.
    let (entry, mut bytes) = unsafe { (&*entry, std::slice::from_raw_parts(bytes, size)) };
    #[cfg(feature="capture")]
    let observed=entry.observed.lock().unwrap().clone();
    #[cfg(feature="capture")]
    if let Some(observed)=&observed{observed.record(8,0,bytes);}
    for _ in 0.. {
        if bytes.is_empty() {
            return 0;
        }
        // SAFETY: `bytes` is live for the call; a write to a helper that ended fails (EPIPE) instead of signalling.
        match unsafe { send(entry.app.as_raw_fd(), bytes.as_ptr().cast(), bytes.len(), NOSIGNAL) } {
            count if count > 0 => {
                #[cfg(feature="capture")]
                if let Some(observed)=&observed{observed.record(3,count as i64,&[]);}
                bytes = &bytes[count as usize..];
            },
            _ if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => {}
            _ => {
                #[cfg(feature="capture")]
                if let Some(observed)=&observed{observed.record(9,i64::from(io::Error::last_os_error().raw_os_error().unwrap_or(5)),&[]);}
                return -1
            },
        }
    }
    unreachable!()
}

/// Ends the helper: its input ends, it stops, and the last `receive` has come when this returns: 0, or -1 when it had
/// failed, why in `message` (NUL-terminated, cut to `room`; a replay's peer: where the app left the recording).
///
/// # Safety
/// `entry` is from `dispatch_helper_open`, closed once, with no `dispatch_helper_send` running; `message` has `room`
/// bytes (NULL with 0).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispatch_helper_close(entry: *mut Entry, message: *mut std::ffi::c_char, room: usize) -> i32 {
    // SAFETY: the caller's contract above.
    let entry = unsafe { Box::from_raw(entry) };
    let _ = interop::sys::eof(entry.app.as_fd());
    entry.threads.into_iter().for_each(|thread| drop(thread.join()));
    #[cfg(feature="capture")]
    if let Some(observed)=entry.observed.lock().unwrap().take(){observed.record(7,0,&[]);}
    #[cfg(feature="capture")]
    if let Some(observer)=entry.observer.lock().unwrap().take(){
        if let Err(error)=observer.finish(){entry.failed.lock().unwrap().get_or_insert_with(||error.to_string());}
    }
    // Only this entry's completed capture lease ends; siblings still own the same case pattern.
    if let Some(identity)=entry.capture{release_capture(identity)}
    let Some(why) = entry.failed.lock().unwrap().take() else { return 0 };
    if room > 0 {
        let bytes = &why.as_bytes()[..why.len().min(room - 1)];
        // SAFETY: `message` has `room` bytes; `bytes` and its NUL fit.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr().cast(), message, bytes.len()); *message.add(bytes.len()) = 0; }
    }
    -1
}

#[cfg(target_os = "linux")]
const NOSIGNAL: i32 = 0x4000; // MSG_NOSIGNAL
#[cfg(not(target_os = "linux"))]
const NOSIGNAL: i32 = 0; // SO_NOSIGPIPE is set on the socket instead.

unsafe extern "C" {
    fn send(fd: i32, buffer: *const c_void, length: usize, flags: i32) -> isize;
    fn signal(number: i32, handler: usize) -> usize;
    #[cfg(target_vendor = "apple")]
    fn setsockopt(fd: i32, level: i32, name: i32, value: *const c_void, length: u32) -> i32;
}

/// SO_NOSIGPIPE on Apple's systems: a write to a closed peer fails instead of signalling.
#[cfg(target_vendor = "apple")]
fn nosigpipe(fd: i32) -> io::Result<()> {
    let on: i32 = 1;
    // SAFETY: SOL_SOCKET/SO_NOSIGPIPE take one native integer; only this socket changes.
    match unsafe { setsockopt(fd, 0xffff, 0x1022, (&on as *const i32).cast(), 4) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(test)]
#[path = "surface.test.rs"]
mod tests;

#[cfg(all(test, feature = "capture"))]
#[path = "reactor.test.rs"]
mod reactor_contract;

/// The live link recorded at its two boundaries: calls and cancels as received, the priority-selected results and
/// notifications as queued. The recording has exactly the bytes the app read, then closes and certifies on EOF.
#[cfg(all(test, feature = "capture"))]
#[test]
fn captured_link_is_the_apps_whole_exchange() {
    if isolation::isolated() { return; }
    use std::io::Write;
    use messages::api::{EnvelopeCall, EnvelopeCancel, MuxKey, MuxOpenParams};
    let path = std::env::temp_dir().join(format!("link-contract-{}.rpl.zst", std::process::id()));
    let (mut app, helper) = UnixStream::pair().unwrap();
    app.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
    let target = path.clone();
    let server = std::thread::spawn(move || {
        let mut writer = captures::Writer::new(File::create_new(target).unwrap()).unwrap();
        writer.push(&captures::Entry { stream: "link".into(), clock: 0,
            event: captures::Event::Open(captures::Open { kind: captures::Kind::FRAMES, name: b"helper-%p.rpl.zst".to_vec(), pid: Some(std::process::id()) }), error: None }).unwrap();
        let mut pipe = Pipe::new(File::from(OwnedFd::from(helper.try_clone().unwrap())), File::from(OwnedFd::from(helper)), None, false).unwrap();
        pipe.capture = Recording(std::sync::Arc::new(std::sync::Mutex::new(Some((writer, std::time::Instant::now(), vec!["link".into()])))));
        serve(pipe, crate::ssh::Provider::default(), Peer::App)
    });
    let calls = [
        Envelope::Call(EnvelopeCall { route: 0, call: 129, part: commands::MuxOpen::PART, command: commands::MuxOpen::ID,
            params: MuxOpenParams { features: None, object: 9, key: MuxKey::Backends }.encoded() }),
        Envelope::Call(EnvelopeCall { route: 7, call: 130, part: 99, command: 0, params: Vec::new() }),
    ];
    let mut input = Vec::new();
    calls.iter().for_each(|e| messages::wire::sized(&mut input, |out| e.write(out)));
    // A read can cut a size or an envelope anywhere; the capture still records exactly whole envelopes.
    for byte in &input { app.write_all(&[*byte]).unwrap(); }
    let (mut output, mut buffer, mut got) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0.. {
        let mut chunk = [0; 4096];
        let n = app.read(&mut chunk).unwrap();
        assert!(n > 0);
        output.extend_from_slice(&chunk[..n]);
        buffer.extend_from_slice(&chunk[..n]);
        got.extend(envelopes(&mut buffer).unwrap());
        if got.iter().any(|e| matches!(e, Envelope::Notify(_))) { break; }
    }
    let cancel = Envelope::Cancel(EnvelopeCancel { route: 0, call: 129 });
    let mut bytes = Vec::new();
    messages::wire::sized(&mut bytes, |out| cancel.write(out));
    app.write_all(&bytes).unwrap();
    input.extend(bytes);
    app.shutdown(std::net::Shutdown::Write).unwrap();
    app.read_to_end(&mut output).unwrap();
    server.join().unwrap().unwrap();
    let mut reader = captures::Reader::new(File::open(&path).unwrap(), 64 << 20).unwrap();
    let mut entries = Vec::new();
    for _ in 0.. {
        let Some(mut e) = reader.next().unwrap() else { break };
        e.clock = 0;
        entries.push(e);
    }
    std::fs::remove_file(path).unwrap();
    let mut expected = vec![captures::Entry { stream: "link".into(), clock: 0,
        event: captures::Event::Open(captures::Open { kind: captures::Kind::FRAMES, name: b"helper-%p.rpl.zst".to_vec(), pid: Some(std::process::id()) }), error: None }];
    // The interleaving is the live helper's; compare each direction whole rather than asserting scheduler timing.
    expected.extend(captures::frames(&input).unwrap().into_iter().map(|b| captures::Entry {
        stream: "link".into(), clock: 0, event: captures::Event::Read(b.to_vec(), None), error: None }));
    expected.extend(captures::frames(&output).unwrap().into_iter().map(|b| captures::Entry {
        stream: "link".into(), clock: 0, event: captures::Event::Write(b.to_vec(), None), error: None }));
    expected.push(captures::Entry { stream: "link".into(), clock: 0, event: captures::Event::Close, error: None });
    let rank = |e: &captures::Entry| match e.event { captures::Event::Open(_) => 0, captures::Event::Read(..) => 1, captures::Event::Write(..) => 2, captures::Event::Close => 3, captures::Event::Record(..) => 4 };
    entries.sort_by_key(rank);
    assert_eq!(entries, expected);
}

#[cfg(test)]
#[path = "surface.state.test.rs"]
mod state_tests;

/// The helper's fixture I/O (`--fixture-io`, the app's test fixture) goes on its link's capture, one stream per
/// connection named by the fixture's root, in one order with the link's frames: what the app's replay asks its fixture
/// again, where the helper did (replay peer.rs).
#[cfg(all(test, feature = "capture"))]
#[test]
fn the_fixture_io_is_recorded_beside_the_link_in_its_order() {
    use crate::parts::git::source::Io;
    use messages::api::{EnvelopeCall, SystemCall, SystemCallParams};
    use std::{io::{Read, Write}, os::{fd::AsRawFd, unix::{fs::PermissionsExt, net::UnixListener}}};
    // A Unix socket's path is short (.cargo/config.toml: DISPATCH_TEST_ROOT).
    let folder = std::path::PathBuf::from(std::env::var_os("DISPATCH_TEST_ROOT").unwrap_or_else(|| std::env::temp_dir().into()))
        .join(format!("fixture-io-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (path, socket) = (folder.join("link.rpl.zst"), folder.join("fixture"));
    let listener = UnixListener::bind(&socket).unwrap();
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).unwrap();
    let answer = Envelope::Result(EnvelopeResult { route: 0, call: 1, outcome: Outcome::Ok(SystemCall { result: Some(crate::value::unsigned(2)), ..Default::default() }.encoded()) });
    let app = {
        let answer = answer.clone();
        std::thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            let (mut buffer, mut chunk) = (Vec::new(), [0; 4096]);
            for _ in 0.. {
                let n = connection.read(&mut chunk).unwrap();
                assert!(n > 0);
                buffer.extend_from_slice(&chunk[..n]);
                if !envelopes(&mut buffer).unwrap().is_empty() { break }
            }
            let mut bytes = Vec::new();
            messages::wire::sized(&mut bytes, |out| answer.write(out));
            connection.write_all(&bytes).unwrap();
            connection.read_to_end(&mut Vec::new()).unwrap();
        })
    };
    let mut writer = captures::Writer::new(File::create_new(&path).unwrap()).unwrap();
    writer.push(&captures::Entry { stream: "link".into(), clock: 0,
        event: captures::Event::Open(captures::Open { kind: captures::Kind::FRAMES, name: b"helper-%p.rpl.zst".to_vec(), pid: Some(std::process::id()) }), error: None }).unwrap();
    let recording = Recording(std::sync::Arc::new(std::sync::Mutex::new(Some((writer, std::time::Instant::now(), vec!["link".into()])))));
    let root = std::path::Path::new("/dispatch-fixture/git");
    let fixture = crate::parts::git::source::Socket::new(socket, root.into(), recording.share()).unwrap();
    let frame = |envelope: &Envelope| { let mut bytes = Vec::new(); messages::wire::sized(&mut bytes, |out| envelope.write(out)); bytes };
    let open = Envelope::Call(EnvelopeCall { route: 0, call: 7, part: commands::GitClose::PART, command: commands::GitClose::ID,
        params: messages::api::GitCloseParams { object: 1 }.encoded() });
    let done = Envelope::Result(EnvelopeResult { route: 0, call: 7, outcome: Outcome::Ok(Vec::new()) });
    recording.frames("link", true, &frame(&open));
    let (cancel, _never) = UnixStream::pair().unwrap();
    let args = crate::value::bytes(b"/dispatch-fixture/git/1/repo/.git").encoded();
    let got = fixture.call(&root.join("1/repo"), "metadata", &args, cancel.as_raw_fd(), Box::new(|| unreachable!("asked the fixture"))).unwrap();
    assert_eq!(got, crate::value::unsigned(2).encoded());
    recording.frames("link", false, &frame(&done));
    recording.close();
    app.join().unwrap();
    let mut reader = captures::Reader::new(File::open(&path).unwrap(), 64 << 20).unwrap();
    let mut entries = Vec::new();
    for _ in 0.. {
        let Some(e) = reader.next().unwrap() else { break };
        entries.push((e.stream, e.event));
    }
    std::fs::remove_dir_all(&folder).unwrap();
    let Some((_, captures::Event::Write(request, None))) = entries.get(3) else { panic!("no request: {entries:?}") };
    let Some(Envelope::Call(call)) = envelopes(&mut request.clone()).unwrap().pop() else { panic!("not a call") };
    let params = SystemCallParams::decode(&call.params).unwrap();
    assert_eq!((params.kind.as_str(), params.value), ("metadata", Some(crate::value::map(vec![
        ("root", crate::value::bytes(b"/dispatch-fixture/git/1/repo")), ("args", crate::value::bytes(b"/dispatch-fixture/git/1/repo/.git"))]))));
    let stream = |s: &str| s.to_string();
    assert_eq!(entries, vec![
        (stream("link"), captures::Event::Open(captures::Open { kind: captures::Kind::FRAMES, name: b"helper-%p.rpl.zst".to_vec(), pid: Some(std::process::id()) })),
        (stream("link"), captures::Event::Read(frame(&open), None)),
        (stream("fixture/0"), captures::Event::Open(captures::Open { kind: captures::Kind::FRAMES, name: root.as_os_str().as_encoded_bytes().to_vec(), pid: Some(std::process::id()) })),
        (stream("fixture/0"), captures::Event::Write(request.clone(), None)),
        (stream("fixture/0"), captures::Event::Read(frame(&answer), None)),
        (stream("fixture/0"), captures::Event::Close),
        (stream("link"), captures::Event::Write(frame(&done), None)),
        (stream("link"), captures::Event::Close),
    ]);
}
