//! One observation lifetime. The host owns sockets; late results stay with this retired lifetime.
use super::{
    binary,
    observer::{self, Observer},
};
use crate::{
    Body, Id,
    control::{Context, Writes},
    json,
};
use std::collections::BTreeMap;
mod set;
pub use set::Set;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    pub source: u64,
    pub pane: Id,
    pub terminal: String,
    pub target: String,
    pub protocol: u32,
    pub cols: u16,
    pub rows: u16,
    pub shown: bool,
    /// Source policy for public reads, in milliseconds. Reads never start more often than once a second.
    pub interval: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    Unsupported(u32),
    Dimensions,
    Native(observer::Reason),
    Transport(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub source: u64,
    pub watch: u64,
    pub request: Request,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Connect(u64),
    Write {
        resource: u64,
        length: usize,
    },
    /// One complete API exchange, including releasing its private connection before returning the reply.
    Read {
        source: u64,
        bytes: Vec<u8>,
    },
    Close(u64),
    /// Wake/Fallback/Unavailable are notifications, without a host result.
    Wake(u64),
    Fallback {
        pane: Id,
        reason: Failure,
    },
    Unavailable {
        pane: Id,
        error: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    Written(usize),
    Blocked,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Output {
    Connected(Result<u64, String>),
    Written(Progress),
    Read(Result<Vec<u8>, String>),
    /// The host has released the resource, including on its transport failure.
    Closed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Result { token: u64, output: Output },
    Bytes { resource: u64, bytes: Vec<u8> },
    Writable(u64),
    Closed(u64),
    Tick,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Connecting,
    Streaming,
    Public,
    Ended,
}

#[derive(Clone, Copy, Debug)]
enum Pending {
    Connect,
    Write(usize),
    Read,
    Close,
}

#[derive(Debug)]
pub struct Port {
    watch: u64,
    spec: Spec,
    phase: Phase,
    observer: Option<Observer>,
    resource: Option<u64>,
    closing: bool,
    pending: BTreeMap<u64, Pending>,
    writes: Writes<()>,
    writing: Option<u64>,
    blocked: bool,
    reading: bool,
    fresh: bool,
    last: Option<Vec<u8>>,
    now: u64,
    due: u64,
    after: u64,
}

impl Port {
    pub fn new<T, E: From<Host>>(
        watch: u64,
        spec: Spec,
        now: u64,
        state: &mut impl Context<T, E>,
    ) -> Self {
        Self::start(watch, spec, now, 0, state)
    }

    fn start<T, E: From<Host>>(
        watch: u64,
        spec: Spec,
        now: u64,
        after: u64,
        state: &mut impl Context<T, E>,
    ) -> Self {
        assert!(
            matches!(
                state.model().node(spec.pane).map(|n| &n.body),
                Some(Body::Pane(_))
            ),
            "observation target is not a pane"
        );
        let protocol = binary::Protocol::new(spec.protocol);
        let mut port = Self {
            watch,
            spec,
            phase: Phase::Connecting,
            observer: None,
            resource: None,
            closing: false,
            pending: BTreeMap::new(),
            // The observer writes exactly Hello and Observe; each obeys the native frame bound.
            writes: Writes::new(2 * (binary::LIMIT + 4)),
            writing: None,
            blocked: false,
            reading: false,
            fresh: true,
            last: None,
            now,
            due: now.max(after),
            after,
        };
        if protocol.is_none() {
            port.fallback(Failure::Unsupported(port.spec.protocol), state);
        } else if !port.spec.shown {
            port.phase = Phase::Public;
            port.poll(state);
        } else if port.spec.cols == 0 || port.spec.rows == 0 {
            port.fallback(Failure::Dimensions, state);
        } else {
            port.emit(
                Request::Connect(port.spec.source),
                Some(Pending::Connect),
                state,
            );
        }
        port
    }

    pub fn advance<T, E: From<Host>>(&mut self, now: u64, event: Event, state: &mut impl Context<T, E>) {
        assert!(now >= self.now, "observation clock went backwards");
        self.now = now;
        if !matches!(
            state.model().node(self.spec.pane).map(|n| &n.body),
            Some(Body::Pane(_))
        ) {
            self.retire(state);
        }
        match event {
            Event::End => self.retire(state),
            Event::Tick if self.phase == Phase::Public && !self.reading && now >= self.due => {
                self.poll(state)
            }
            Event::Writable(resource)
                if self.phase == Phase::Streaming && self.resource == Some(resource) =>
            {
                self.blocked = false;
                self.pump(state);
            }
            Event::Bytes { resource, bytes }
                if self.phase == Phase::Streaming && self.resource == Some(resource) =>
            {
                let mut updates = Vec::new();
                self.observer
                    .as_mut()
                    .expect("streaming observer missing")
                    .receive(&bytes, &mut updates);
                self.updates(updates, state);
            }
            Event::Closed(resource)
                if self.phase == Phase::Streaming && self.resource == Some(resource) =>
            {
                let mut updates = Vec::new();
                self.observer
                    .as_mut()
                    .expect("streaming observer missing")
                    .end(&mut updates);
                self.updates(updates, state);
            }
            Event::Result { token, output } => {
                let pending = self
                    .pending
                    .remove(&token)
                    .expect("unknown or duplicate observation result");
                match (pending, output) {
                    (Pending::Connect, Output::Connected(result)) => match result {
                        Ok(resource) => {
                            self.resource = Some(resource);
                            if self.phase == Phase::Connecting {
                                self.phase = Phase::Streaming;
                                let mut updates = Vec::new();
                                self.observer = Some(Observer::new(
                                    binary::Protocol::new(self.spec.protocol).unwrap(),
                                    self.spec.terminal.clone(),
                                    self.spec.cols,
                                    self.spec.rows,
                                    &mut updates,
                                ));
                                self.updates(updates, state);
                            } else {
                                self.close(state);
                            }
                        }
                        Err(error) => self.fallback(Failure::Transport(error), state),
                    },
                    (Pending::Write(length), Output::Written(progress)) => {
                        assert_eq!(
                            self.writing.take(),
                            Some(token),
                            "observation write token changed"
                        );
                        match progress {
                            Progress::Written(count) => {
                                assert!(count <= length, "observation write exceeds offered bytes");
                                if count == 0 {
                                    self.fallback(
                                        Failure::Transport(
                                            "native observer write returned zero".into(),
                                        ),
                                        state,
                                    );
                                } else {
                                    self.writes.advance(count);
                                }
                            }
                            Progress::Blocked => self.blocked = true,
                            Progress::Failed(error) => {
                                self.fallback(Failure::Transport(error), state)
                            }
                        }
                        if self.phase == Phase::Streaming {
                            self.pump(state);
                        } else {
                            self.writes.cancel();
                            self.close(state);
                        }
                    }
                    (Pending::Read, Output::Read(result)) => {
                        assert!(
                            std::mem::replace(&mut self.reading, false),
                            "observation read was not pending"
                        );
                        if self.phase == Phase::Public {
                            let text = result.and_then(|bytes| {
                                let data = json::parse(&bytes)
                                    .map_err(|_| "malformed pane.read reply".to_owned())?;
                                let root = data.root();
                                if let Some(error) = root.get("error") {
                                    return Err(format!(
                                        "{}: {}",
                                        error.get("code").and_then(|v| v.str()).unwrap_or("error"),
                                        error
                                            .get("message")
                                            .and_then(|v| v.str())
                                            .unwrap_or("pane.read failed")
                                    ));
                                }
                                let text = (|| {
                                    (root.get("id")?.str()? == "pane.read").then_some(())?;
                                    let result = root.get("result")?;
                                    (result.get("type")?.str()? == "pane_read").then_some(())?;
                                    let read = result.get("read")?;
                                    (read.get("pane_id")?.str()? == self.spec.target
                                        && read.get("source")?.str()? == "visible"
                                        && read.get("format")?.str()? == "ansi"
                                        && !read.get("truncated")?.bool()?)
                                    .then_some(())?;
                                    Some(read.get("text")?.str()?.as_bytes().to_vec())
                                })();
                                text.ok_or_else(|| {
                                    "invalid or truncated pane.read result".to_owned()
                                })
                            });
                            match text {
                                Ok(bytes) if self.last.as_ref() != Some(&bytes) => {
                                    self.render(&bytes, true, state);
                                    self.last = Some(bytes);
                                }
                                Ok(_) => {}
                                Err(error) => {
                                    self.emit(
                                        Request::Unavailable {
                                            pane: self.spec.pane,
                                            error,
                                        },
                                        None,
                                        state,
                                    );
                                }
                            }
                            self.emit(Request::Wake(self.due.max(now)), None, state);
                        }
                    }
                    (Pending::Close, Output::Closed) => {
                        assert!(
                            std::mem::replace(&mut self.closing, false),
                            "observation close was not pending"
                        );
                        self.resource
                            .take()
                            .expect("closed observation resource missing");
                    }
                    _ => panic!("wrong observation result kind"),
                }
            }
            _ => {}
        }
    }

    /// Only the matching outstanding write can borrow its bytes, until the next advance.
    pub fn data(&self, token: u64) -> &[u8] {
        assert_eq!(self.writing, Some(token), "not an observation write token");
        self.writes
            .front()
            .expect("observation write has no bytes")
            .1
    }

    pub fn settled(&self) -> bool {
        self.phase == Phase::Ended && self.pending.is_empty() && self.resource.is_none()
    }

    fn emit<T, E: From<Host>>(
        &mut self,
        request: Request,
        pending: Option<Pending>,
        state: &mut impl Context<T, E>,
    ) -> u64 {
        let token = state.emit(
            Host {
                source: self.spec.source,
                watch: self.watch,
                request,
            }
            .into(),
        );
        if let Some(pending) = pending {
            assert!(
                self.pending.insert(token, pending).is_none(),
                "observation effect token reused"
            );
        }
        token
    }

    fn poll<T, E: From<Host>>(&mut self, state: &mut impl Context<T, E>) {
        if self.now < self.due {
            self.emit(Request::Wake(self.due), None, state);
        } else {
            assert!(
                self.phase == Phase::Public && !self.reading,
                "overlapping observation read"
            );
            self.reading = true;
            self.after = self
                .now
                .checked_add(1000)
                .expect("observation clock exhausted");
            self.due = self
                .now
                .checked_add(self.spec.interval.max(1000))
                .expect("observation clock exhausted");
            let bytes = format!(r#"{{"id":"pane.read","method":"pane.read","params":{{"pane_id":{},"source":"visible","format":"ansi","strip_ansi":false}}}}"#, super::quote(&self.spec.target)).into_bytes();
            self.emit(
                Request::Read {
                    source: self.spec.source,
                    bytes,
                },
                Some(Pending::Read),
                state,
            );
        }
    }

    fn updates<T, E: From<Host>>(
        &mut self,
        updates: Vec<observer::Update>,
        state: &mut impl Context<T, E>,
    ) {
        for update in updates {
            match update {
                observer::Update::Write(bytes) => {
                    self.writes
                        .push((), bytes)
                        .expect("observer exceeded its two-message bound");
                }
                observer::Update::Frame { bytes, .. } => self.render(&bytes, false, state),
                observer::Update::Fallback(reason) => self.fallback(Failure::Native(reason), state),
            }
        }
        self.pump(state);
    }

    fn render<T, E>(&mut self, bytes: &[u8], replace: bool, state: &mut impl Context<T, E>) {
        let out = state.model().output(self.spec.pane);
        if self.fresh {
            out.extend_from_slice(b"\x1b[?1049h\x1b[?7l");
            self.fresh = false;
        }
        if replace {
            out.extend_from_slice(b"\x1b[H\x1b[2J");
        }
        out.extend_from_slice(bytes);
    }

    fn pump<T, E: From<Host>>(&mut self, state: &mut impl Context<T, E>) {
        if self.phase != Phase::Streaming || self.writing.is_some() || self.blocked {
            return;
        }
        if let Some((_, bytes)) = self.writes.front() {
            let request = Request::Write {
                resource: self.resource.expect("streaming resource missing"),
                length: bytes.len(),
            };
            let length = bytes.len();
            self.writing = Some(self.emit(request, Some(Pending::Write(length)), state));
        }
    }

    fn fallback<T, E: From<Host>>(&mut self, reason: Failure, state: &mut impl Context<T, E>) {
        if matches!(self.phase, Phase::Public | Phase::Ended) {
            return;
        }
        self.phase = Phase::Public;
        self.observer = None;
        self.emit(
            Request::Fallback {
                pane: self.spec.pane,
                reason,
            },
            None,
            state,
        );
        if self.writing.is_none() {
            self.writes.cancel();
            self.close(state);
        }
        self.poll(state);
    }

    fn retire<T, E: From<Host>>(&mut self, state: &mut impl Context<T, E>) {
        self.phase = Phase::Ended;
        self.observer = None;
        if self.writing.is_none() {
            self.writes.cancel();
            self.close(state);
        }
    }

    fn close<T, E: From<Host>>(&mut self, state: &mut impl Context<T, E>) {
        if let Some(resource) = self.resource
            && !self.closing
            && self.writing.is_none()
        {
            self.closing = true;
            self.emit(Request::Close(resource), Some(Pending::Close), state);
        }
    }
}
