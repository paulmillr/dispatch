//! Queues owned by the host for harnesses without a native queue (upstream dispatch/queue.rs).
use crate::tape::Tape;
use messages::api;
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    path::PathBuf,
};
mod file;
pub(crate) mod store;
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Attachment {
    pub path: String,
    pub image: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Error {
    pub code: &'static str,
    pub message: String,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for Error {}
fn storage(error: impl std::fmt::Display) -> Error {
    Error {
        code: "storage",
        message: format!("The queue could not be saved on the host: {error}"),
    }
}
#[path = "queue/io.rs"]
mod disk;
use store::{Answer, Awaiting, Bound, Op, Owner, Record};
type Key = (u16, String);
#[derive(Clone)]
enum Done {
    Reply(u64, u64),
    Take(u64, u64, api::ChatMode),
    Claim,
    Finish,
    Left(u64),
}
struct Pending {
    op: Op,
    done: Option<Done>,
}
struct Line {
    binding: crate::chat::Binding,
    harness: String,
    mux: String,
    terminal: String,
    path: Option<PathBuf>,
    record: Option<Record>,
    pending: VecDeque<Pending>,
    running: bool,
    sending: bool,
    checking: bool,
    waiting: bool,
    /// When the send it waits on was written: `ACKNOWLEDGED` later it waits no more.
    written: Option<u64>,
    revoked: bool,
    walking: bool,
    dirty: bool,
    acknowledged: Option<Awaiting>,
    retry: Option<u64>,
    /// The item last refused, why, and how many times in a row: told with the queue, which tries on in silence else.
    refused: Option<(String, String, u32)>,
    probed: Option<u64>,
    edits: BTreeMap<String, u64>,
    holder: Option<u64>,
}
impl Line {
    /// In the host's store, for an agent in tmux, and nothing holds its first message back.
    fn sendable(&self) -> bool {
        self.path.is_some() && self.mux == "tmux" && self.record.as_ref().is_some_and(Record::sendable)
    }
    fn snapshot(&self) -> Vec<api::ChatQueued> {
        let mut items = self
            .record
            .as_ref()
            .map(Record::snapshot)
            .unwrap_or_default();
        if let Some((id, why, times)) = &self.refused
            && let Some(item) = items.iter_mut().find(|item| item.id == *id)
            && (item.paused == Some(api::ChatPause::NEEDS_EDIT)
                || item.paused.is_none() && *times >= TOLD)
        {
            item.error = Some(why.clone());
        }
        items
    }
}
/// How long (ms) an agent may take to show that it took a message typed into it (busy, or new records). A command that
/// starts no turn shows nothing, and the rest of the queue waited behind it for good. The next item still goes only to
/// an idle agent whose prompt is empty, so a message whose Return was lost is named then, never typed onto.
const ACKNOWLEDGED: u64 = 30_000;
/// Refusals in a row after which a waiting item says why: one that passes within a second or two is no news.
const TOLD: u32 = 3;
/// How long (ms) an item refused `times` in a row waits: a second at first, then up to eight.
fn pause(times: u32) -> u64 {
    1000 << (times.saturating_sub(1) / 5).min(3)
}
/// Refusals the same item would get for ever: it waits for an edit instead.
fn final_refusal(error: &str) -> bool {
    ["attention:", "invalid_input:", "command_arguments:", "shell_command:"]
        .iter()
        .any(|code| error.starts_with(code))
}
pub(super) enum Event {
    Queue(u32, Vec<api::ChatQueued>),
    Reply(u64, u64, api::Outcome),
    Check(Key, crate::chat::Binding),
    Send(
        Key,
        crate::chat::Binding,
        store::Item,
        Option<(u64, u64)>,
        bool,
    ),
}
enum Work {
    Prepared(io::Result<Owner>),
    Changed(Key, disk::Result),
    Probed(Key, Vec<Owner>),
}
#[derive(Clone)]
enum Flight {
    Check(Key, crate::chat::Binding),
    Send(Key, Option<(u64, u64)>, Option<String>),
    Direct(Key),
}
pub(super) struct Queues {
    lines: BTreeMap<Key, Line>,
    storage: PathBuf,
    tape: Tape,
    section: String,
    owner: Option<Owner>,
    preparing: bool,
    worker: Option<crate::parts::work::Worker<Work>>,
    watch: Option<crate::watch::Shared>,
    serial: u64,
    events: VecDeque<Event>,
    flights: BTreeMap<u64, Flight>,
    closing: bool,
}
impl Queues {
    pub fn new(storage: PathBuf, tape: Tape, section: String) -> Self {
        Self {
            lines: BTreeMap::new(),
            storage,
            tape,
            section,
            owner: None,
            preparing: false,
            worker: None,
            watch: None,
            serial: 0,
            events: VecDeque::new(),
            flights: BTreeMap::new(),
            closing: false,
        }
    }
    fn me(&self, key: &Key) -> Owner {
        if self.lines[key].path.is_some() {
            self.owner.unwrap_or(store::UNSET)
        } else {
            store::UNSET
        }
    }
    pub fn key(binding: &crate::chat::Binding) -> Key {
        (
            binding.terminal,
            binding.session.clone().unwrap_or_default(),
        )
    }
    pub fn bind(
        &mut self,
        harness: &str,
        binding: &crate::chat::Binding,
        mux: &str,
        terminal: &str,
    ) -> io::Result<()> {
        let key = Self::key(binding);
        if let Some(line) = self.lines.get_mut(&key) {
            line.binding = binding.clone();
            line.harness = harness.into();
            line.mux = mux.into();
            line.terminal = terminal.into();
            line.path = (!key.1.is_empty()).then(|| store::path(&self.storage, harness, &key.1));
            return Ok(());
        }
        let path = (!key.1.is_empty()).then(|| store::path(&self.storage, harness, &key.1));
        self.lines.insert(
            key.clone(),
            Line {
                binding: binding.clone(),
                harness: harness.into(),
                mux: mux.into(),
                terminal: terminal.into(),
                path,
                record: None,
                pending: VecDeque::new(),
                running: false,
                sending: false,
                checking: false,
                waiting: false,
                written: None,
                revoked: false,
                walking: false,
                dirty: false,
                acknowledged: None,
                retry: None,
                refused: None,
                probed: None,
                edits: BTreeMap::new(),
                holder: None,
            },
        );
        Ok(())
    }
    pub fn open(&mut self, binding: &crate::chat::Binding) -> io::Result<()> {
        let key = Self::key(binding);
        if self
            .lines
            .get(&key)
            .is_some_and(|l| l.path.is_some() && !l.pending.iter().any(|p| p.op == Op::Read))
        {
            self.change(&key, Op::Read, None)?;
        }
        Ok(())
    }
    pub fn observe(&mut self, binding: &crate::chat::Binding, busy: Option<bool>) {
        if let Some(line) = self.lines.get_mut(&Self::key(binding)) {
            if busy != Some(false) {
                line.waiting = false;
                line.written = None;
                if let Some(waiting) = line.record.as_ref().and_then(|r| r.awaiting.clone()) {
                    line.acknowledged = Some(waiting)
                }
            }
            line.dirty = true;
        }
    }
    pub fn command(
        &mut self,
        client: u64,
        call: u64,
        binding: &crate::chat::Binding,
        command: &api::command::Chat,
        attachments: &[api::ChatAttachment],
    ) -> io::Result<bool> {
        let key = Self::key(binding);
        let owner = self.me(&key);
        let bound = Bound::of(binding);
        use api::command::Chat as C;
        let op = match command {
            C::QueueAdd(p) => {
                valid(&p.text, p.command, !attachments.is_empty())?;
                if ![
                    api::ChatMode::PROMPT,
                    api::ChatMode::STEER,
                    api::ChatMode::FOLLOW_UP,
                ]
                .contains(&p.mode)
                {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                let random = disk::random(&self.tape, &format!("{}/ids", self.section))?;
                Op::Add {
                    id: format!("q-{random:016x}"),
                    text: p.text.clone(),
                    mode: p.mode,
                    command: p.command,
                    binding: bound,
                    attachments: attachments
                        .iter()
                        .map(|a| {
                            Ok(Attachment {
                                path: std::str::from_utf8(&a.path)
                                    .map_err(|_| io::ErrorKind::InvalidInput)?
                                    .into(),
                                image: a.image,
                            })
                        })
                        .collect::<io::Result<_>>()?,
                }
            }
            C::QueueEdit(p) => {
                if let Some(text) = &p.text {
                    valid(text, p.command, false)?;
                }
                Op::Update {
                    id: p.item.clone(),
                    revision: p.revision,
                    text: p.text.clone(),
                    command: Some(p.command),
                    binding: bound,
                }
            }
            C::QueueOrder(p) => {
                if p.items.is_empty() {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                Op::Reorder(p.items.clone())
            }
            C::QueueHold(p) => {
                self.lines.get_mut(&key).unwrap().holder = p.held.then_some(client);
                Op::Hold {
                    held: p.held,
                    owner,
                }
            }
            C::QueueEditing(p) => {
                let line = self.lines.get_mut(&key).unwrap();
                if p.editing {
                    line.edits.insert(p.item.clone(), client);
                } else {
                    line.edits.remove(&p.item);
                }
                Op::Edit {
                    id: p.item.clone(),
                    revision: p.revision,
                    editing: p.editing,
                    owner,
                }
            }
            C::QueueResume(_) => {
                self.lines.get_mut(&key).unwrap().revoked = false;
                Op::Restore
            }
            C::QueueSend(p) => {
                if self.lines[&key].sending || self.lines[&key].walking {
                    return Err(io::Error::other("busy: Input is already being sent"));
                }
                let item = self.lines[&key]
                    .record
                    .as_ref()
                    .and_then(|r| {
                        r.items
                            .iter()
                            .find(|i| i.id == p.item && i.revision == p.revision)
                    })
                    .filter(|i| i.pause.is_none() && i.binding == bound)
                    .ok_or(io::ErrorKind::InvalidInput)?;
                let op = Op::Take {
                    id: item.id.clone(),
                    revision: item.revision,
                    binding: bound,
                };
                self.change(&key, op, Some(Done::Take(client, call, p.mode)))?;
                return Ok(true);
            }
            _ => return Ok(false),
        };
        self.change(&key, op, Some(Done::Reply(client, call)))?;
        Ok(true)
    }
    fn change(&mut self, key: &Key, op: Op, done: Option<Done>) -> io::Result<()> {
        self.lines
            .get_mut(key)
            .ok_or(io::ErrorKind::NotFound)?
            .pending
            .push_back(Pending { op, done });
        self.pump(key)
    }
    fn worker(&mut self) -> io::Result<&mut crate::parts::work::Worker<Work>> {
        if self.worker.is_none() {
            self.worker = Some(crate::parts::work::Worker::new(
                1,
                256,
                self.tape.clone(),
                format!("{}/worker", self.section),
            )?)
        }
        Ok(self.worker.as_mut().unwrap())
    }
    fn job(&mut self) -> u64 {
        self.serial = self.serial.checked_add(1).expect("queue job id exhausted");
        self.serial
    }
    /// Whether the worker takes a job now: none while as many as it holds are out, and the operation waits for a
    /// later pass; a worker that cannot start or refuses is that operation's error (`refuse`), never the helper's.
    fn room(&mut self) -> io::Result<bool> {
        Ok(self.worker()?.room())
    }
    /// The line's next operation failed before it ran (its worker refused it): answered so, the next goes on.
    fn refuse(&mut self, key: &Key, error: io::Error) -> io::Result<()> {
        self.settle(key, (Err(storage(error)), None))
    }
    fn pump(&mut self, key: &Key) -> io::Result<()> {
        let line = &self.lines[key];
        if line.running || line.pending.is_empty() {
            return Ok(());
        }
        if line.path.is_some() {
            match self.room() {
                Ok(true) => {}
                Ok(false) => return Ok(()),
                Err(error) => return self.refuse(key, error),
            }
        }
        if self.lines[key].path.is_some() && self.owner.is_none() {
            if self.preparing {
                return Ok(());
            }
            let id = self.job();
            let tape = self.tape.clone();
            let section = format!("{}/prepare", self.section);
            let directory = self.storage.join(store::DIRECTORY);
            if let Err(error) = self.worker().and_then(|worker| worker.submit(id, move || {
                Work::Prepared(disk::prepare(&tape, &section, &directory))
            })) {
                return self.refuse(key, error);
            }
            self.preparing = true;
            return Ok(());
        }
        let me = self.me(key);
        let line = self.lines.get_mut(key).unwrap();
        line.running = true;
        let pending = line.pending.front().unwrap();
        let op = pending.op.resolved(me);
        let empty = Record::new(&line.harness, &key.1, &line.mux, &line.terminal);
        if let Some(path) = line.path.clone() {
            let id = self.job();
            let tape = self.tape.clone();
            let section = format!("{}/job/{id}", self.section);
            let job = key.clone();
            if let Err(error) = self.worker().and_then(|worker| worker.submit(id, move || {
                Work::Changed(job, disk::change(&tape, &section, path, empty, op))
            })) {
                return self.refuse(key, error);
            }
        } else {
            let mut next = line.record.clone().unwrap_or(empty);
            let answer = next.apply(&op);
            let record = answer.is_ok().then(|| (!next.empty()).then_some(next));
            self.settle(key, (answer, record))?;
        }
        Ok(())
    }
    fn settle(&mut self, key: &Key, (answer, record): disk::Result) -> io::Result<()> {
        let line = self.lines.get_mut(key).unwrap();
        line.running = false;
        let pending = line.pending.pop_front().expect("a running queue operation");
        let before = line.snapshot();
        let sendable = line.sendable();
        if let Some(record) = record {
            line.record = record;
        }
        line.dirty = true;
        // Stored and free to go: sent whoever stays connected, and whatever they show.
        if !sendable && line.sendable() || pending.done.is_some() && matches!(pending.op, Op::Add { .. }) && line.sendable() {
            crate::drain::launch(&self.tape);
        }
        if before != line.snapshot()
            || pending.done.is_some() && pending.op != Op::Read && answer.is_ok()
        {
            self.events
                .push_back(Event::Queue(line.binding.chat, line.snapshot()));
        }
        match pending.done {
            Some(Done::Reply(client, call)) => self.events.push_back(Event::Reply(
                client,
                call,
                match answer {
                    Ok(Answer::Added(item)) => api::Outcome::Ok(item.encoded()),
                    Ok(_) => api::Outcome::Ok(Vec::new()),
                    Err(e) => api::Outcome::Error(e.to_string()),
                },
            )),
            Some(Done::Take(client, call, mode)) => match answer {
                Ok(Answer::Taken(mut item)) => {
                    item.mode = mode;
                    line.sending = true;
                    line.waiting = true;
                    self.events.push_back(Event::Send(
                        key.clone(),
                        line.binding.clone(),
                        item,
                        Some((client, call)),
                        false,
                    ));
                }
                Err(e) => self.events.push_back(Event::Reply(
                    client,
                    call,
                    api::Outcome::Error(e.to_string()),
                )),
                _ => unreachable!("take returns the removed item"),
            },
            Some(Done::Claim) => match answer {
                Ok(Answer::Claimed(item)) => {
                    line.waiting = true;
                    self.events.push_back(Event::Send(
                        key.clone(),
                        line.binding.clone(),
                        item,
                        None,
                        true,
                    ));
                }
                _ => line.sending = false,
            },
            Some(Done::Left(_)) => {}
            Some(Done::Finish) => {
                line.sending = false;
            }
            None => {}
        }
        self.pump(key)
    }
    /// The lines of chats this helper no longer has (`live` says which it has) go once nothing of theirs is in flight,
    /// held or waiting (a line stayed for every conversation the helper ever saw, and each took a job of the
    /// worker's at every change of the store); a chat that comes back binds its line again, from its stored record.
    pub fn retire(&mut self, live: impl Fn(u32) -> bool) {
        let flying: std::collections::BTreeSet<Key> = self.flights.values().map(|flight| match flight {
            Flight::Direct(key) | Flight::Check(key, _) | Flight::Send(key, ..) => key.clone(),
        }).collect();
        self.lines.retain(|key, line| live(line.binding.chat) || line.running || !line.pending.is_empty() || line.sending
            || line.checking || line.holder.is_some() || !line.edits.is_empty() || flying.contains(key));
    }
    /// Physical walks and deferred commands belong to the same Backend as this line's sends.
    pub fn walking(&mut self, chats: &std::collections::BTreeSet<u32>) {
        for line in self.lines.values_mut() {
            let walking = chats.contains(&line.binding.chat);
            if line.walking && !walking {
                line.dirty = true;
            }
            line.walking = walking;
        }
    }
    pub fn step(&mut self, now: u64) -> io::Result<()> {
        let mut results = Vec::new();
        if let Some(worker) = &mut self.worker {
            worker.drain(|done| {
                if let Some(value) = done.value {
                    results.push(value)
                }
            })?;
        }
        for result in results {
            match result {
                Work::Prepared(result) => {
                    self.preparing = false;
                    match result {
                        Ok(owner) => {
                            self.owner = Some(owner);
                            if self.watch.is_none() {
                                if let Ok(watch) = crate::watch::Observer::new(
                                    self.tape.clone(),
                                    format!("{}/watch", self.section),
                                ) {
                                    let armed = watch
                                        .borrow_mut()
                                        .watch(&self.storage.join(store::DIRECTORY), true);
                                    if armed.is_ok() {
                                        self.watch = Some(watch)
                                    }
                                }
                            }
                        }
                        Err(error) => {
                            let keys = self.lines.keys().cloned().collect::<Vec<_>>();
                            for key in keys {
                                let pending =
                                    std::mem::take(&mut self.lines.get_mut(&key).unwrap().pending);
                                for item in pending {
                                    if let Some(
                                        Done::Reply(client, call) | Done::Take(client, call, _),
                                    ) = item.done
                                    {
                                        self.events.push_back(Event::Reply(
                                            client,
                                            call,
                                            api::Outcome::Error(storage(&error).to_string()),
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
                Work::Changed(key, result) => self.settle(&key, result)?,
                Work::Probed(key, owners) => {
                    if !owners.is_empty() {
                        // A probe that outlived its line (retired meanwhile) has nothing to release.
                        if self.lines.contains_key(&key) { self.change(&key, Op::Release(owners), None)?; }
                    }
                }
            }
        }
        let changed = if let Some(watch) = &self.watch {
            !watch.borrow_mut().changed()?.is_empty()
        } else {
            false
        };
        if changed {
            for key in self
                .lines
                .iter()
                .filter_map(|(key, l)| {
                    (l.path.is_some()
                        && !l
                            .pending
                            .iter()
                            .any(|p| p.op == Op::Read && p.done.is_none()))
                    .then_some(key.clone())
                })
                .collect::<Vec<_>>()
            {
                self.change(&key, Op::Read, None)?;
            }
        }
        let keys = self.lines.keys().cloned().collect::<Vec<_>>();
        for key in &keys {
            self.pump(key)?;
        }
        if self.closing {
            return Ok(());
        }
        for key in keys {
            let me = self.me(&key);
            let line = self.lines.get_mut(&key).unwrap();
            if line.retry.is_some_and(|at| at <= now) {
                line.retry = None;
                line.dirty = true;
            }
            if !line.sending && line.written.is_some_and(|at| now >= at + ACKNOWLEDGED) {
                line.written = None;
                line.waiting = false;
                line.dirty = true;
                line.acknowledged = line.record.as_ref().and_then(|r| r.awaiting.clone()).filter(|a| a.owner == me);
            }
            if line.probed.is_some_and(|at| now >= at + 30_000) {
                line.probed = None;
                line.dirty = true;
            }
            if !line.dirty
                || line.running
                || !line.pending.is_empty()
                || line.revoked
                || line.walking
                || line.sending
                || line.checking
                || line.retry.is_some()
            {
                continue;
            }
            line.dirty = false;
            let Some(record) = &line.record else { continue };
            if record.awaiting.is_none() {
                line.acknowledged = None;
            }
            let op = if let Some(seen) = line
                .acknowledged
                .take()
                .filter(|a| record.awaiting.as_ref() == Some(a))
            {
                Some(Op::Acknowledge(seen))
            } else if line.waiting {
                continue;
            } else if me != store::UNSET
                && (record.items.iter().any(|i| i.claim == Some(me))
                    || record.awaiting.as_ref().is_some_and(|a| a.owner == me))
            {
                Some(Op::Lost(me))
            } else if let Some(first) = record.items.first() {
                if record.claimed()
                    || first.editing.is_some()
                    || record.awaiting.is_some()
                    || record.hold.is_some()
                {
                    let owners = record.foreign(&me);
                    if !owners.is_empty() && line.probed.is_none() && self.room().unwrap_or(false) {
                        let line = self.lines.get_mut(&key).unwrap();
                        line.probed = Some(now);
                        let id = self.job();
                        let tape = self.tape.clone();
                        let section = format!("{}/probe/{id}", self.section);
                        let key = key.clone();
                        let probe = self.worker().and_then(|worker| worker.submit(id, move || {
                            let observed = crate::process::observed::Observed::new(tape, section);
                            let ended = owners
                                .into_iter()
                                .filter(|owner| match observed.identity(owner.pid) {
                                    Ok(p) => [p.seconds, p.microseconds] != owner.start,
                                    Err(e)
                                        if matches!(
                                            e.kind(),
                                            io::ErrorKind::NotFound
                                                | io::ErrorKind::PermissionDenied
                                        ) =>
                                    {
                                        true
                                    }
                                    _ => false,
                                })
                                .collect();
                            Work::Probed(key, ended)
                        }));
                        // A probe the worker refused is tried again after the probe's wait (`probed`).
                        if let Err(error) = probe { note!("dispatch-helper: a queue owner probe was not started: {error}"); }
                    }
                    continue;
                } else if first.pause.is_some() {
                    continue;
                } else if !first.binding.matches(&line.binding) {
                    Some(Op::Moved {
                        id: first.id.clone(),
                    })
                } else {
                    line.checking = true;
                    self.events
                        .push_back(Event::Check(key.clone(), line.binding.clone()));
                    continue;
                }
            } else {
                continue;
            };
            if let Some(op) = op {
                self.change(&key, op, None)?;
            }
        }
        Ok(())
    }
    pub fn events(&mut self) -> Vec<Event> {
        self.events.drain(..).collect()
    }
    pub fn check(&mut self, id: u64, key: Key, binding: crate::chat::Binding) {
        self.flights.insert(id, Flight::Check(key, binding));
    }
    pub fn send(&mut self, id: u64, key: Key, client: Option<(u64, u64)>, claimed: Option<String>) {
        self.flights.insert(id, Flight::Send(key, client, claimed));
    }
    /// Something of this queue is under way: what it holds is about to change.
    pub fn moving(&self, binding: &crate::chat::Binding) -> bool {
        self.lines.get(&Self::key(binding)).is_some_and(|line| {
            line.running || line.sending || line.checking || line.walking || !line.pending.is_empty()
        })
    }
    /// The head whose delivery is uncertain, bound to this agent (ask `moving` first): its id and text. None for
    /// one with attachments (their paths follow the text).
    pub fn uncertain(&self, binding: &crate::chat::Binding) -> Option<(&str, &str)> {
        let line = self.lines.get(&Self::key(binding)).filter(|line| !line.revoked)?;
        let item = line.record.as_ref()?.items.first()?;
        (item.pause == Some(api::ChatPause::UNCERTAIN)
            && item.claim.is_none()
            && item.attachments.is_empty()
            && !item.command
            && item.binding.matches(binding))
        .then_some((&item.id, &item.text))
    }
    /// The agent's prompt holds that head, unsent (`Op::Unsent`).
    pub fn unsent(&mut self, binding: &crate::chat::Binding, id: String) -> io::Result<()> {
        self.change(&Self::key(binding), Op::Unsent { id }, None)
    }
    pub fn snapshot(&self, binding: &crate::chat::Binding) -> Vec<api::ChatQueued> {
        self.lines
            .get(&Self::key(binding))
            .map(Line::snapshot)
            .unwrap_or_default()
    }
    pub fn native(&self, id: u64) -> bool {
        !matches!(self.flights.get(&id), Some(Flight::Direct(_)) | None)
    }
    pub fn automatic(&self, id: u64) -> bool {
        matches!(self.flights.get(&id), Some(Flight::Send(_, None, Some(_))))
    }
    pub fn direct(
        &mut self,
        id: u64,
        binding: &crate::chat::Binding,
        send: bool,
    ) -> io::Result<()> {
        let key = Self::key(binding);
        let me = self.me(&key);
        let line = self.lines.get_mut(&key).unwrap();
        let foreign = send
            && line.record.as_ref().is_some_and(|r| {
                r.items
                    .iter()
                    .any(|i| i.claim.is_some_and(|owner| owner != me))
            });
        if foreign || line.sending {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "busy: Input is already being sent",
            ));
        }
        line.sending = true;
        line.waiting = send;
        self.flights.insert(id, Flight::Direct(key));
        Ok(())
    }
    pub fn owns(&self, id: u64) -> bool {
        self.flights.contains_key(&id)
    }
    pub fn reply(
        &mut self,
        id: u64,
        outcome: &api::Outcome,
        values: &[(&crate::chat::Binding, &api::ChatValue)],
        now: u64,
    ) -> io::Result<bool> {
        let Some(flight) = self.flights.remove(&id) else {
            return Ok(false);
        };
        match flight {
            Flight::Direct(key) => {
                let line = self.lines.get_mut(&key).unwrap();
                line.sending = false;
                line.dirty = true;
                let sent = match outcome {
                    api::Outcome::Ok(bytes) => api::ChatSent::decode(bytes),
                    _ => None,
                };
                if sent.is_some_and(|s| s.written || s.uncertain) {
                    line.written = line.waiting.then_some(now);
                } else {
                    line.waiting = false;
                }
                return Ok(false);
            }
            Flight::Check(key, binding) => {
                let line = self.lines.get_mut(&key).unwrap();
                line.checking = false;
                let idle = matches!(outcome, api::Outcome::Ok(_))
                    && values.iter().any(|(b, v)| {
                        **b == binding && !v.busy && v.attention.is_none() && v.dialog.is_none()
                    });
                if idle
                    && !line.revoked
                    && !line.walking
                    && !line.sending
                    && !line.waiting
                    && line.retry.is_none()
                    && !self.closing
                    && let Some(first) = line.record.as_ref().and_then(|r| r.items.first())
                {
                    let op = Op::Claim {
                        id: first.id.clone(),
                        owner: self.me(&key),
                        binding: Bound::of(&binding),
                    };
                    self.lines.get_mut(&key).unwrap().sending = true;
                    self.change(&key, op, Some(Done::Claim))?;
                }
            }
            Flight::Send(key, client, claimed) => {
                let sent = match outcome {
                    api::Outcome::Ok(bytes) => api::ChatSent::decode(bytes),
                    _ => None,
                };
                let result = if sent.as_ref().is_some_and(|s| s.written) {
                    store::Outcome::Written
                } else if sent.as_ref().is_some_and(|s| s.uncertain) {
                    store::Outcome::Uncertain
                } else if matches!(outcome,api::Outcome::Error(error) if final_refusal(error))
                {
                    store::Outcome::NeedsEdit
                } else {
                    store::Outcome::Retry
                };
                let line = self.lines.get_mut(&key).unwrap();
                line.dirty = true;
                let before = line.snapshot();
                let why = match outcome {
                    api::Outcome::Error(error) => Some(error.clone()),
                    _ => sent.as_ref().and_then(|sent| sent.reason.clone()),
                };
                line.refused = match (&claimed, result) {
                    (Some(item), store::Outcome::Retry | store::Outcome::NeedsEdit) => {
                        let times = line
                            .refused
                            .take()
                            .filter(|(id, ..)| id == item)
                            .map_or(0, |(.., times)| times);
                        let why = why.unwrap_or_else(|| "The agent did not take it.".into());
                        Some((item.clone(), why, times.saturating_add(1)))
                    }
                    _ => None,
                };
                line.written = (result == store::Outcome::Written && line.waiting).then_some(now);
                if result != store::Outcome::Written {
                    line.waiting = false;
                }
                if result == store::Outcome::Retry {
                    let times = line.refused.as_ref().map_or(1, |(.., times)| *times);
                    line.retry = Some(now.saturating_add(pause(times)));
                }
                if before != line.snapshot() {
                    self.events
                        .push_back(Event::Queue(line.binding.chat, line.snapshot()));
                }
                if let Some(item) = claimed {
                    let owner = self.me(&key);
                    self.change(
                        &key,
                        Op::Finish {
                            id: item,
                            owner,
                            outcome: result,
                        },
                        Some(Done::Finish),
                    )?;
                } else {
                    self.lines.get_mut(&key).unwrap().sending = false;
                }
                if let Some((client, call)) = client {
                    self.events
                        .push_back(Event::Reply(client, call, outcome.clone()));
                }
            }
        }
        Ok(true)
    }
    pub fn stop(&mut self, binding: &crate::chat::Binding) -> io::Result<()> {
        let key = Self::key(binding);
        if self.lines.contains_key(&key) {
            self.change(&key, Op::Stop, None)?;
        }
        Ok(())
    }
    pub fn revoke(&mut self) -> io::Result<()> {
        for key in self.lines.keys().cloned().collect::<Vec<_>>() {
            let line = self.lines.get_mut(&key).unwrap();
            if line.revoked {
                continue;
            }
            line.revoked = true;
            self.change(&key, Op::Revoke, None)?;
            let me = self.me(&key);
            if me != store::UNSET {
                self.change(&key, Op::Lost(me), None)?;
            }
        }
        Ok(())
    }
    pub fn left(&mut self, client: u64) -> io::Result<()> {
        for key in self.lines.keys().cloned().collect::<Vec<_>>() {
            let line = self.lines.get_mut(&key).unwrap();
            let ids = line
                .edits
                .iter()
                .filter_map(|(id, c)| (*c == client).then_some(id.clone()))
                .collect::<Vec<_>>();
            line.edits.retain(|_, c| *c != client);
            let hold = line.holder == Some(client);
            if hold {
                line.holder = None;
            }
            if !ids.is_empty() || hold {
                let owner = self.me(&key);
                self.change(
                    &key,
                    Op::Left { owner, ids, hold },
                    Some(Done::Left(client)),
                )?;
            }
        }
        Ok(())
    }
    pub fn released(&self, client: u64) -> bool {
        !self.lines.values().any(|line| {
            line.pending
                .iter()
                .any(|p| matches!(p.done,Some(Done::Left(owner)) if owner==client))
        })
    }
    pub fn deadline(&self, now: u64) -> Option<u64> {
        self.lines
            .values()
            .flat_map(|l| {
                [
                    l.retry,
                    l.written.filter(|_| !self.closing).map(|at| at + ACKNOWLEDGED),
                    l.probed.map(|at| at + 30_000),
                    (!self.closing
                        && l.dirty
                        && l.record.is_some()
                        && !l.running
                        && !l.sending
                        && !l.checking
                        && l.pending.is_empty()
                        && !l.revoked
                        && !l.walking
                        && l.retry.is_none())
                    .then_some(now),
                ]
            })
            .flatten()
            .min()
    }
    pub fn descriptors(&self) -> Vec<(crate::io::Descriptor, bool)> {
        self.worker
            .as_ref()
            .and_then(|w| w.descriptor())
            .into_iter()
            .chain(self.watch.as_ref().and_then(|w| w.borrow().descriptor()))
            .collect()
    }
    pub fn close(&mut self) -> io::Result<()> {
        if self.closing {
            return Ok(());
        }
        self.closing = true;
        let clients = self
            .lines
            .values()
            .flat_map(|l| l.holder.into_iter().chain(l.edits.values().copied()))
            .collect::<std::collections::BTreeSet<_>>();
        for client in clients {
            self.left(client)?;
        }
        Ok(())
    }
    pub fn finished(&mut self) -> io::Result<bool> {
        if !self.flights.is_empty()
            || self
                .lines
                .values()
                .any(|l| l.running || !l.pending.is_empty() || l.sending)
        {
            return Ok(false);
        }
        if let Some(worker) = &mut self.worker {
            worker.close()?;
            if !worker.finish()? {
                return Ok(false);
            }
        }
        if let Some(watch) = self.watch.take() {
            watch.borrow_mut().close()?;
        }
        Ok(true)
    }
}
fn valid(text: &str, command: bool, attached: bool) -> io::Result<()> {
    if command && text.trim_start().starts_with('!') {
        return Err(io::Error::other("shell_command:"));
    }
    if text.len() > store::TEXT
        || (!attached && text.trim().is_empty())
        || text.chars().any(|c| c < ' ' && !matches!(c, '\n' | '\t'))
        || attached && command
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}
#[cfg(test)]
#[path = "queue/queue.test.rs"]
mod tests;
