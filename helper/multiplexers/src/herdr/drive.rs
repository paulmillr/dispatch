//! Source observation and correlated mutations, retaining IO until its exact job finishes.
use super::{Herdr, watch};
use crate::{
    Adapter, Body, Channel, Error, Id, Out,
    control::{Failure, Context},
    json,
};
use std::collections::{BTreeMap, VecDeque};
mod command;
pub use command::{Plan, Mutation};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub source: u64,
    pub request: Request,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Open one private API connection, write this line, report lines then Finished at EOF/release.
    Api(Vec<u8>),
    /// Release the original API job; it still reports exactly one Finished.
    Cancel(u64),
    Wake(u64),
    Unavailable(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Line {
        token: u64,
        bytes: Vec<u8>,
    },
    Finished {
        token: u64,
        error: Option<String>,
    },
    Observe {
        watch: u64,
        event: watch::Event,
    },
    /// The caller updated the model's aggregate shown union.
    Refresh,
    Interval {
        pane: Id,
        millis: u64,
    },
    Restart,
    Tick,
    End,
    /// The server is gone: settle as End does, but keep every herdr id, so the last tree stays what was shown.
    Lost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Purpose {
    Subscription,
    Snapshot,
    Mutation,
}

#[derive(Debug)]
struct Api {
    purpose: Purpose,
    serial: u64,
    seen: bool,
    retired: bool,
}

#[derive(Debug)]
pub struct Driver<T = ()> {
    source: u64,
    adapter: Herdr,
    watches: watch::Set,
    pending: BTreeMap<u64, Api>,
    subscription: Option<u64>,
    intervals: BTreeMap<Id, u64>,
    retry: Option<u64>,
    now: u64,
    ended: bool,
    ready: bool,
    calls: VecDeque<Call<T>>,
    active: Option<Active<T>>,
    /// Exact observed native layout facts, including ratios the public cell model does not carry.
    snapshot: Vec<u8>,
    /// Where each pane moved out of its split came from (Plan::Restore), by terminal; the active extraction's own.
    origins: BTreeMap<String, command::Origin>,
    extracting: Option<(u64, command::Origin)>,
}

#[derive(Debug)]
struct Call<T> {
    id: u64,
    plan: Plan,
    map: Mapper<T>,
    continuation: Option<command::Continuation>,
    outcome: Option<Mutation>,
    relocation: Option<command::Relocation>,
}
#[derive(Debug)]
enum Mapper<T> { Unit(fn(Result<(), Failure>)->T), Mutation(fn(Result<Mutation, Failure>)->T) }
impl<T> Mapper<T> {
    fn apply(&self, result:Result<Mutation,Failure>)->T { match self { Self::Unit(map)=>map(result.map(|_|())),Self::Mutation(map)=>map(result) } }
}
#[derive(Debug)]
struct Active<T> {
    call: Call<T>,
    stage: Stage,
}
#[derive(Debug)]
enum Stage {
    Prepare { after: u64 },
    Reply {
        token: u64,
        check: command::Check,
    },
    Snapshot {
        after: u64,
        result: Result<command::Receipt, Failure>,
    },
}

impl<T> Driver<T> {
    pub fn adapter(&self)->&Herdr { &self.adapter }
    pub fn adapter_mut(&mut self)->&mut Herdr { &mut self.adapter }
    pub fn ready(&self)->bool{self.ready}
    /// Whether `pane` was moved out of a split it can go back to (Plan::Restore).
    pub fn restorable(&self,pane:Id)->bool{self.adapter.key(pane).is_some_and(|terminal|self.origins.contains_key(terminal))}
    /// Whether a call submitted before `call` still runs or waits: one server's commands run in the order asked
    /// (upstream rpc.rs, one request at a time), and what reads the server beside them (a close's inspection) waits too.
    pub fn earlier(&self,call:u64)->bool{self.active.as_ref().is_some_and(|active|active.call.id<call)||self.calls.iter().any(|queued|queued.id<call)}
    pub fn relocating(&self)->bool{self.active.as_ref().is_some_and(|active|active.call.relocation.is_some())||self.calls.iter().any(|call|call.relocation.is_some())}
    pub fn new<E>(source: u64, backend: Id, now: u64, state: &mut impl Context<T, E>) -> Self
    where
        E: From<Host> + From<watch::Host>,
    {
        assert!(
            matches!(
                state.model().node(backend).map(|n| &n.body),
                Some(Body::Backend(_))
            ),
            "Herdr source target is not a backend"
        );
        let mut driver = Self {
            source,
            adapter: Herdr::new(true, backend),
            watches: watch::Set::default(),
            pending: BTreeMap::new(),
            subscription: None,
            intervals: BTreeMap::new(),
            retry: None,
            now,
            ended: false,
            ready: false,
            calls: VecDeque::new(),
            active: None,
            snapshot: Vec::new(),
            origins: BTreeMap::new(),
            extracting: None,
        };
        let mut outgoing = Vec::new();
        driver.adapter.start(state.model(), &mut outgoing);
        driver.flush(outgoing, state);
        driver
    }

    pub fn advance<E>(
        &mut self,
        now: u64,
        event: Event,
        state: &mut impl Context<T, E>,
    ) -> Result<(), Error>
    where
        E: From<Host> + From<watch::Host>,
    {
        assert!(now >= self.now, "Herdr source clock went backwards");
        self.now = now;
        match event {
            Event::Observe { watch, event } => self.watches.advance(now, watch, event, state),
            Event::Line { token, bytes } => {
                let api = self
                    .pending
                    .get_mut(&token)
                    .expect("unknown Herdr API line job");
                if api.retired || self.ended {
                    return Ok(());
                }
                assert!(
                    api.purpose == Purpose::Subscription || !api.seen,
                    "multiple replies on one Herdr API job"
                );
                api.seen = true;
                let (purpose, serial) = (api.purpose, api.serial);
                let mut outgoing = Vec::new();
                let parsed = std::str::from_utf8(&bytes)
                    .map_err(|_| Error::Malformed)
                    .and_then(|_| json::parse(&bytes));
                if purpose == Purpose::Mutation {
                    self.answer(
                        token,
                        parsed.as_ref().ok().map(|v| v.root()),
                        &mut outgoing,
                        state,
                    );
                    self.flush(outgoing, state);
                    return Ok(());
                }
                let result = match parsed {
                    Ok(data) => {
                        if data.root().get("error").is_some() {
                            self.reject(
                                token,
                                format!("Herdr API: {}", std::str::from_utf8(&bytes).unwrap()),
                                state,
                            );
                            return Ok(());
                        }
                        let result = data.root().get("result");
                        let kind = result.and_then(|v| v.get("type")).and_then(|v| v.str());
                        let valid = if purpose == Purpose::Snapshot {
                            kind == Some("session_snapshot")
                                && result
                                    .and_then(|v| v.get("snapshot"))
                                    .is_some_and(|snapshot| {
                                        ["panes", "tabs", "workspaces", "layouts"].iter().all(
                                            |field| {
                                                snapshot
                                                    .get(field)
                                                    .is_some_and(|v| v.kind() == json::Kind::Array)
                                            },
                                        )
                                    })
                        } else {
                            kind == Some("subscription_started")
                                || data.root().get("event").is_some()
                        };
                        if !valid {
                            self.reject(token, "Herdr API: Malformed".into(), state);
                            return Err(Error::Malformed);
                        }
                        self.adapter
                            .control(state.model(), data.root(), &mut outgoing)
                    }
                    Err(error) => Err(error),
                };
                if let Err(error) = result {
                    self.reject(token, format!("Herdr API: {error:?}"), state);
                    return Err(error);
                }
                self.flush(outgoing, state);
                self.refresh(state);
                if purpose == Purpose::Snapshot {
                    self.snapshot = bytes;
                    self.ready = true;
                    self.confirmed(serial, state);
                }
            }
            Event::Finished { token, error } => {
                let api = self
                    .pending
                    .remove(&token)
                    .expect("unknown or duplicate Herdr API finish");
                if self.subscription == Some(token) {
                    self.subscription = None;
                }
                if !api.retired && !self.ended {
                    if api.purpose != Purpose::Subscription && api.seen {
                        return Ok(());
                    }
                    if api.purpose == Purpose::Mutation {
                        if !api.seen {
                            let mut outgoing = Vec::new();
                            self.answer(token, None, &mut outgoing, state);
                            self.flush(outgoing, state);
                        }
                        return Ok(());
                    }
                    let error = error.or_else(|| {
                        if api.purpose == Purpose::Subscription {
                            Some("Herdr event stream closed".into())
                        } else if !api.seen {
                            Some("Herdr API closed before its reply".into())
                        } else {
                            None
                        }
                    });
                    if let Some(error) = error {
                        if api.purpose == Purpose::Snapshot {
                            self.adapter.asking = false;
                            if self
                                .active
                                .as_ref()
                                .is_some_and(|a| matches!(a.stage, Stage::Snapshot { .. } | Stage::Prepare { .. }))
                            {
                                self.complete(Err(command::uncertain()), state);
                            }
                        }
                        self.ready = false;
                        self.schedule(error, state);
                    }
                }
            }
            Event::End | Event::Lost => {
                self.ended = true;
                self.ready = false;
                self.retry = None;
                self.cancel(state);
                self.watches.end(now, state);
                if event == Event::End {
                    let ids: Vec<_> = self.adapter.keys.ids().map(|(_, id)| id).collect();
                    for id in ids {
                        state.model().remove(id);
                    }
                    self.adapter.keys.prune(state.model());
                    self.adapter.names.clear();
                    self.adapter.frames.clear();
                    self.adapter.pin=None;
                }
                if self.active.is_some() {
                    self.complete(Err(command::uncertain()), state);
                }
                for call in self.calls.drain(..) {
                    state.finish(
                        call.id,
                        call.map.apply(Err(Failure {
                            // Not "expired" (a node that ended meanwhile, which the app takes as gone): the source went, so
                            // the command never ran and the app restores what it showed (HerdrTests:499).
                            code: "ended".into(),
                            message: "Herdr source ended.".into(),
                        })),
                    );
                }
            }
            _ if self.ended => {}
            Event::Refresh => self.refresh(state),
            Event::Interval { pane, millis } => {
                if !self.adapter.names.contains_key(&pane) {
                    return Err(Error::Unknown);
                }
                self.intervals.insert(pane, millis);
                self.refresh(state);
            }
            Event::Restart => {
                if self.active.as_ref().is_some_and(|active|active.call.relocation.is_some()){self.complete(Err(command::uncertain()),state);}
                self.cancel(state);
                self.watches.set(now, self.source, vec![], state);
                self.adapter.asking = false;
                self.ready = false;
                if let Some(active) = &mut self.active {
                    let result = match &active.stage {
                        Stage::Reply { .. } | Stage::Prepare { .. } => Err(command::uncertain()),
                        Stage::Snapshot { result, .. } => result.clone(),
                    };
                    active.stage = Stage::Snapshot {
                        after: self.adapter.requests,
                        result,
                    };
                }
                self.retry = None;
                let mut outgoing = Vec::new();
                self.adapter.start(state.model(), &mut outgoing);
                self.flush(outgoing, state);
            }
            Event::Tick => {
                if self.retry.is_some_and(|due| now >= due) {
                    self.retry = None;
                    let mut outgoing = Vec::new();
                    if self.subscription.is_none() {
                        self.adapter
                            .subscribe(self.adapter.watched.clone(), &mut outgoing);
                    }
                    self.adapter.snapshot(&mut outgoing);
                    self.flush(outgoing, state);
                }
            }
        }
        self.pump(state);
        Ok(())
    }

    pub fn data(&self, watch: u64, token: u64) -> &[u8] {
        self.watches.data(watch, token)
    }

    pub fn settled(&self) -> bool {
        self.ended
            && self.pending.is_empty()
            && self.watches.settled()
            && self.active.is_none()
            && self.calls.is_empty()
    }

    fn emit<E: From<Host>>(&self, request: Request, state: &mut impl Context<T, E>) -> u64 {
        state.emit(
            Host {
                source: self.source,
                request,
            }
            .into(),
        )
    }

    fn flush<E: From<Host>>(&mut self, outgoing: Vec<Out>, state: &mut impl Context<T, E>) {
        for out in outgoing {
            let Out::Write(Channel::Control, bytes) = out else {
                unreachable!("Herdr observation emitted a control operation");
            };
            let data = json::parse(&bytes).expect("invalid generated Herdr API line");
            let method = data
                .root()
                .get("method")
                .and_then(|v| v.str())
                .expect("Herdr API method missing");
            let subscription = method == "events.subscribe";
            assert!(
                subscription || method == "session.snapshot",
                "Herdr observation emitted a mutation"
            );
            if subscription && let Some(old) = self.subscription.take() {
                let api = self
                    .pending
                    .get_mut(&old)
                    .expect("Herdr subscription job missing");
                api.retired = true;
                self.emit(Request::Cancel(old), state);
            }
            let token = self.issue(
                bytes,
                if subscription {
                    Purpose::Subscription
                } else {
                    Purpose::Snapshot
                },
                state,
            );
            if subscription {
                self.subscription = Some(token);
            }
        }
    }

    fn issue<E: From<Host>>(
        &mut self,
        bytes: Vec<u8>,
        purpose: Purpose,
        state: &mut impl Context<T, E>,
    ) -> u64 {
        let token = self.emit(Request::Api(bytes), state);
        assert!(
            self.pending
                .insert(
                    token,
                    Api {
                        purpose,
                        serial: self.adapter.requests,
                        seen: false,
                        retired: false
                    }
                )
                .is_none(),
            "Herdr API effect token reused"
        );
        token
    }

    fn refresh<E: From<watch::Host>>(&mut self, state: &mut impl Context<T, E>) {
        let mut specs = self.adapter.observations(state.model(), self.source, 1000);
        // Every pane's screen is kept (spec: the helper holds each pane's state; which one a viewer looks at is not
        // known), and each is streamed by its observer: herdr sends its frames when the screen changes, nothing while
        // it does not. Hidden panes were read with pane.read every second instead, each read a verified connection of
        // its own: a 28-pane session's helper at a third of a core reading screens that had not changed. (herdr 0.9.5's
        // socket API has no output-changed subscription: events.subscribe refuses pane.output_changed, events.wait
        // matches agent states only.) A pane the observer cannot stream (an older protocol, no size) is still read.
        for spec in &mut specs {
            spec.shown = true;
        }
        for spec in &mut specs {
            spec.interval = self.intervals.get(&spec.pane).copied().unwrap_or(1000);
        }
        self.intervals
            .retain(|pane, _| self.adapter.names.contains_key(pane));
        self.watches.set(self.now, self.source, specs, state);
    }

    fn cancel<E: From<Host>>(&mut self, state: &mut impl Context<T, E>) {
        let tokens: Vec<_> = self
            .pending
            .iter_mut()
            .filter_map(|(token, api)| {
                if api.retired {
                    return None;
                }
                api.retired = true;
                Some(*token)
            })
            .collect();
        self.subscription = None;
        for token in tokens {
            self.emit(Request::Cancel(token), state);
        }
    }

    fn reject<E: From<Host>>(&mut self, token: u64, error: String, state: &mut impl Context<T, E>) {
        self.pending
            .get_mut(&token)
            .expect("rejected Herdr API job missing")
            .retired = true;
        self.emit(Request::Cancel(token), state);
        if self.pending[&token].purpose == Purpose::Snapshot {
            self.adapter.asking = false;
            if self
                .active
                .as_ref()
                .is_some_and(|a| matches!(a.stage, Stage::Snapshot { .. } | Stage::Prepare { .. }))
            {
                self.complete(Err(command::uncertain()), state);
            }
        }
        self.ready = false;
        self.schedule(error, state);
    }

    fn schedule<E: From<Host>>(&mut self, error: String, state: &mut impl Context<T, E>) {
        let at = self
            .now
            .checked_add(1000)
            .expect("Herdr source clock exhausted");
        self.retry = Some(self.retry.map_or(at, |due| due.min(at)));
        self.emit(Request::Unavailable(error), state);
        self.emit(Request::Wake(self.retry.unwrap()), state);
    }
}
