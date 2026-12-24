//! Chat's split state transport: key plus typed update, as git and pty. Only senders have deadlines; receivers reply
//! to arrivals. The parent exposes complete, keyed updates and never exposes state pieces to the app.
use super::PART;
use crate::surface::Out;
use messages::api::{self, ChatKey, ChatUpdate, Envelope, notify};
use state::{Answer, Command, Notify, Object as _, Recovery, Replica, Resend, State};
use std::collections::BTreeMap;

struct Sent {
    state: State,
    resend: Resend,
    made: bool,
    paused: bool,
}

impl Sent {
    fn new(version: u64) -> Sent {
        Sent { state: State::new(version, &[]), resend: Resend::default(), made: false, paused: false }
    }
}

struct Host {
    key: ChatKey,
    replica: Replica,
    paused: bool,
}

#[derive(Default)]
pub(super) struct Udp {
    timing: crate::timing::Timing,
    sent: BTreeMap<u32, Sent>,
    hosts: BTreeMap<(u64, u32), Host>,
    version: u64,
}

impl Udp {
    pub fn timing(&mut self, timing: &crate::timing::Timing) {
        self.timing = timing.clone();
        for sent in self.sent.values_mut() { self.timing.resend(&mut sent.resend) }
    }
    pub fn open(&mut self, object: u32) {
        self.sent.insert(object, Sent::new(self.version));
    }

    pub fn close(&mut self, object: u32) {
        self.sent.remove(&object);
    }

    pub fn send(&mut self, object: u32, key: ChatKey, update: ChatUpdate, now: u64) -> Vec<notify::Chat> {
        assert!(fits(&key, &update, object), "a chat update belongs to its open key and object");
        let sent = self.sent.entry(object).or_insert_with(|| Sent::new(self.version));
        self.timing.resend(&mut sent.resend);
        let pieces = sent.state.send(object, &api::ChatState { key, update }.encoded(), Recovery::Ask);
        self.version = self.version.max(sent.state.version());
        sent.made = true;
        if sent.paused { return Vec::new() }
        for piece in &pieces { sent.resend.sent(piece, now) }
        pieces.into_iter().map(carry).collect()
    }

    /// Whether to replace queued pieces, then the answer. An early have-set and a complete acknowledgement send
    /// nothing and leave any chunks already on the way alone.
    pub fn answer(&mut self, command: Command, now: u64) -> (bool, Vec<notify::Chat>) {
        let object = command.object();
        if matches!(command, Command::Cancel(_)) {
            if let Some(sent) = self.sent.get_mut(&object) {
                sent.paused = true;
                sent.resend = Resend::default();
            }
            return (true, Vec::new());
        }
        let Some(sent) = self.sent.get_mut(&object) else {
            self.version = self.version.checked_add(1).expect("chat transport version exhausted");
            return (false, vec![notify::Chat::Gone(api::StateGone { object, version: self.version })]);
        };
        sent.paused = false;
        if !sent.made || !sent.resend.heard(&command, now) { return (false, Vec::new()) }
        let (replace, pieces) = match sent.state.answer(&command) {
            Answer::Reply(piece) => (false, vec![piece]),
            Answer::Stream(runs) if !runs.is_empty() => (true, sent.state.push(object, &runs)),
            Answer::Stream(_) => (false, Vec::new()),
        };
        for piece in &pieces { sent.resend.sent(piece, now) }
        (replace, pieces.into_iter().map(carry).collect())
    }

    pub fn deadline(&self) -> Option<u64> {
        self.sent.values().filter(|sent| !sent.paused).filter_map(|sent| sent.resend.deadline()).min()
    }

    pub fn poll(&mut self, now: u64) -> Vec<notify::Chat> {
        let mut out = Vec::new();
        for (&object, sent) in self.sent.iter_mut().filter(|(_, sent)| !sent.paused) {
            if sent.resend.poll(now) {
                let piece = sent.state.announce(object);
                sent.resend.sent(&piece, now);
                out.push(carry(piece));
            }
        }
        out
    }

    /// Observe the app's reliable opens/closes before the host can answer. An object reopened under another key
    /// gets a fresh replica; the key in a completed value rejects late data from the previous open.
    pub fn relay(&mut self, envelope: &Envelope) -> bool {
        let Envelope::Call(call) = envelope else { return true };
        if call.part != PART { return true }
        let Some(api::Command::Chat(command)) = api::Command::read(call.part, call.command, &call.params) else { return true };
        match command {
            api::command::Chat::Open(p) => {
                self.hosts.insert((call.route, p.object), Host { key: p.key, replica: Replica::default(), paused: false });
            }
            api::command::Chat::Close(p) => { self.hosts.remove(&(call.route, p.object)); }
            command => if let Some(command) = requested(command) {
                // Our reply may have queued before the app cancelled or closed. It cannot resume that transfer.
                if call.call >= crate::relay::RESERVED && !matches!(command, Command::Cancel(_)) {
                    return self.hosts.get(&(call.route, command.object())).is_some_and(|host| !host.paused);
                }
                if let Some(host) = self.hosts.get_mut(&(call.route, command.object())) {
                    host.paused = matches!(command, Command::Cancel(_));
                }
            },
        }
        true
    }

    pub fn receive(&mut self, route: u64, piece: Notify) -> Option<ChatUpdate> {
        let object = piece.object();
        let host = self.hosts.get_mut(&(route, object))?;
        if host.paused { return None }
        let complete = host.replica.apply(piece);
        // A gone queued before a reliable reopen can arrive before its new root. Keep the open and version floor.
        if !complete || host.replica.gone() { return None }
        let bytes = host.replica.state().expect("a complete chat replica holds its state").bytes();
        // A host's word: bytes that are no chat value are shown to nobody (never a panic of this helper).
        let value = api::ChatState::decode(&bytes)?;
        (value.key == host.key && fits(&host.key, &value.update, object)).then_some(value.update)
    }

    pub fn reply(&mut self) -> Vec<(u64, api::Command)> {
        self.hosts.iter_mut().filter(|(_, host)| !host.paused).filter_map(|(&(route, object), host)| {
            host.replica.reply(object).map(|command| (route, api::Command::Chat(match command {
                Command::Have(v) => api::command::Chat::Have(v),
                Command::GetHashes(v) => api::command::Chat::GetHashes(v),
                Command::Cancel(v) => api::command::Chat::Cancel(v),
            })))
        }).collect()
    }
}

fn fits(key: &ChatKey, update: &ChatUpdate, object: u32) -> bool {
    match (key, super::child(key), update) {
        (ChatKey::List, _, ChatUpdate::List(v)) => v.object == object,
        (_, Some(super::Child::Top), ChatUpdate::Listing(v)) => v.object == object,
        (_, Some(super::Child::Open | super::Child::Block(_)), ChatUpdate::Records(v)) => v.object == object,
        (ChatKey::Catalog(_), _, ChatUpdate::Catalog(v)) => v.object == object,
        (_, Some(super::Child::Output(_) | super::Child::Diff(..)), ChatUpdate::Text(v)) => v.object == object,
        _ => false,
    }
}

pub(super) fn notification(update: ChatUpdate) -> Option<notify::Chat> {
    Some(match update {
        ChatUpdate::List(v) => notify::Chat::List(v),
        ChatUpdate::Listing(v) => notify::Chat::Listing(v),
        ChatUpdate::Records(v) => notify::Chat::Records(v),
        ChatUpdate::Catalog(v) => notify::Chat::Catalog(v),
        ChatUpdate::Text(v) => notify::Chat::Text(v),
        _ => return None,
    })
}

fn carry(piece: Notify) -> notify::Chat {
    match piece {
        Notify::Root(v) => notify::Chat::Root(v),
        Notify::Chunk(v) => notify::Chat::Chunk(v),
        Notify::Hashes(v) => notify::Chat::Hashes(v),
        Notify::Gone(v) => notify::Chat::Gone(v),
    }
}

pub(super) fn carried(value: notify::Chat) -> Option<Notify> {
    Some(match value {
        notify::Chat::Root(v) => Notify::Root(v),
        notify::Chat::Chunk(v) => Notify::Chunk(v),
        notify::Chat::Hashes(v) => Notify::Hashes(v),
        notify::Chat::Gone(v) => Notify::Gone(v),
        _ => return None,
    })
}

pub(super) fn requested(command: api::command::Chat) -> Option<Command> {
    Some(match command {
        api::command::Chat::Have(v) => Command::Have(v),
        api::command::Chat::GetHashes(v) => Command::GetHashes(v),
        api::command::Chat::Cancel(v) => Command::Cancel(v),
        _ => return None,
    })
}

/// The newest value replaces unsent pieces, including when an object is closed or reused.
pub(super) fn discard(object: u32, out: &mut Out) {
    out.envelopes.retain(|envelope| {
        let Envelope::Notify(n) = envelope else { return true };
        let Some(api::Notify::Chat(n)) = api::Notify::read(n.part, n.notify, &n.data) else { return true };
        let id = match n {
            notify::Chat::List(v) => v.object,
            notify::Chat::Listing(v) => v.object,
            notify::Chat::Records(v) => v.object,
            notify::Chat::Catalog(v) => v.object,
            notify::Chat::Text(v) => v.object,
            n => return carried(n).is_none_or(|n| n.object() != object),
        };
        id != object
    });
}
