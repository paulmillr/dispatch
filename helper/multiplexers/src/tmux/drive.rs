//! Correlated prefix reads on one exclusive control stream. The host owns its transport lifetime.
//!
//! ```
//! use dispatch_protocol_mux::{Backend, control::{Failure, Prefix, State}, tmux::{Tmux, drive::{Driver, Event, Host}}};
//! let mut state: State<Result<Prefix, Failure>, Host> = State::new();
//! let backend = state.model().backend("server", Backend::default());
//! let mut driver = Driver::new(1, Tmux::new(true, backend));
//! driver.advance(Event::Start, &mut state).unwrap();
//! let step = state.commit(); // Execute its effects against this verified stream.
//! ```
use super::Tmux;
pub use crate::control::{Binding, Prefix};
use crate::{
    Adapter, Channel, Error, Id, Out,
    control::{Failure, State, Writes},
};
use std::collections::VecDeque;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub source: u64,
    pub request: Request,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Borrow bytes with Driver::data; return exactly one Written result for this token.
    Write,
    /// Cancel the original write. Its original token must still receive exactly one result.
    Cancel(u64),
    Unavailable(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Written {
    Progress(usize),
    Blocked,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Start,
    Line(Vec<u8>),
    Written { token: u64, result: Written },
    Writable,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Status {
    Success,
    Error,
    Skipped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Boundary {
    Start,
    End,
}

pub(super) struct Receipt<'a> {
    pub line: u64,
    pub status: Status,
    pub bytes: &'a [u8],
}

#[derive(Debug)]
struct Call<T> {
    id: u64,
    node: Id,
    map: fn(Result<Prefix, Failure>) -> T,
}

#[derive(Debug)]
struct Active<T> {
    call: Call<T>,
    replies: Vec<(u64, Option<Answer>)>,
    offered: bool,
}

type Answer = Result<Vec<u8>, Failure>;

#[derive(Debug)]
pub struct Driver<T = ()> {
    source: u64,
    adapter: Tmux,
    calls: VecDeque<Call<T>>,
    active: Option<Active<T>>,
    writes: Writes<u64>,
    pending: Option<u64>,
    blocked: bool,
    started: bool,
    ended: bool,
}

impl<T> Driver<T> {
    /// Adopt the parser and model identities of this verified exclusive control stream.
    pub fn new(source: u64, adapter: Tmux) -> Self {
        let started = adapter.session.is_some() || adapter.lines != 0;
        Self {
            source,
            adapter,
            calls: VecDeque::new(),
            active: None,
            writes: Writes::new(usize::MAX),
            pending: None,
            blocked: false,
            started,
            ended: false,
        }
    }

    pub fn prefix<E: From<Host>>(
        &mut self,
        call: u64,
        node: Id,
        map: fn(Result<Prefix, Failure>) -> T,
        state: &mut State<T, E>,
    ) {
        assert!(
            !self.calls.iter().any(|c| c.id == call)
                && !self.active.as_ref().is_some_and(|a| a.call.id == call),
            "duplicate tmux call id"
        );
        if self.ended {
            state.finish(
                call,
                map(Err(Failure {
                    code: "expired".into(),
                    message: "Tmux control stream ended".into(),
                })),
            );
            return;
        }
        self.calls.push_back(Call {
            id: call,
            node,
            map,
        });
        self.pump(state);
    }

    /// The outstanding effect owns this slice until its Written result, including after End.
    pub fn data(&self, token: u64) -> &[u8] {
        assert_eq!(self.pending, Some(token), "unknown tmux write token");
        self.writes.front().expect("tmux write buffer missing").1
    }

    pub fn settled(&self) -> bool {
        self.ended
            && self.pending.is_none()
            && self.writes.retained() == 0
            && self.active.is_none()
            && self.calls.is_empty()
    }

    pub fn advance<E: From<Host>>(
        &mut self,
        event: Event,
        state: &mut State<T, E>,
    ) -> Result<(), Error> {
        let mut outgoing = Vec::new();
        match event {
            Event::Written { token, result } => {
                assert_eq!(
                    self.pending.take(),
                    Some(token),
                    "unknown tmux write result"
                );
                match result {
                    Written::Progress(count) => {
                        self.writes.advance(count);
                        self.blocked = count == 0;
                    }
                    Written::Blocked => self.blocked = true,
                    Written::Failed(reason) => {
                        if !self.ended {
                            self.end(&reason, state);
                            state.emit(
                                Host {
                                    source: self.source,
                                    request: Request::Unavailable(reason),
                                }
                                .into(),
                            );
                        }
                    }
                }
                if self.ended {
                    self.writes.cancel();
                }
            }
            Event::End => self.end("Tmux control stream ended", state),
            Event::Writable if !self.ended => self.blocked = false,
            Event::Start => {
                assert!(!self.started && !self.ended, "tmux stream started twice");
                self.started = true;
                self.adapter.start(state.model(), &mut outgoing);
            }
            Event::Line(bytes) if !self.ended => {
                let mut replies: Vec<(u64, Answer)> = Vec::new();
                let mut boundary = None;
                let active = &self.active;
                let result = self.adapter.receive_with(
                    state.model(),
                    Channel::Control,
                    &bytes,
                    &mut outgoing,
                    &mut |receipt| {
                        if active.as_ref().is_some_and(|active| {
                            active.replies.iter().any(|(line, _)| *line == receipt.line)
                        }) {
                            let result = if receipt.status == Status::Success {
                                Ok(receipt.bytes.to_vec())
                            } else {
                                Err(Failure {
                                    code: "native".into(),
                                    message: String::from_utf8_lossy(receipt.bytes).into_owned(),
                                })
                            };
                            replies.push((receipt.line, result));
                        }
                    },
                    &mut boundary,
                );
                if let Err(error) = result {
                    self.end("Malformed tmux control stream", state);
                    return Err(error);
                }
                match boundary {
                    Some(Boundary::Start) if self.started => {
                        let reason = "Tmux control stream restarted; replace its source capability";
                        self.end(reason, state);
                        state.emit(
                            Host {
                                source: self.source,
                                request: Request::Unavailable(reason.into()),
                            }
                            .into(),
                        );
                        return Ok(());
                    }
                    Some(Boundary::Start) => self.started = true,
                    Some(Boundary::End) => {
                        self.end("Tmux control stream ended", state);
                        return Ok(());
                    }
                    None => {}
                }
                for (line, result) in replies {
                    let slot = self
                        .active
                        .as_mut()
                        .unwrap()
                        .replies
                        .iter_mut()
                        .find(|(serial, _)| *serial == line)
                        .unwrap();
                    assert!(
                        slot.1.replace(result).is_none(),
                        "duplicate tmux command reply"
                    );
                }
                if self
                    .active
                    .as_ref()
                    .is_some_and(|active| active.replies.iter().all(|(_, reply)| reply.is_some()))
                {
                    let active = self.active.take().unwrap();
                    let result: Result<Vec<_>, _> = active
                        .replies
                        .into_iter()
                        .map(|(_, reply)| reply.unwrap())
                        .collect();
                    state.finish(
                        active.call.id,
                        (active.call.map)(result.map(|replies| {
                            let text: Vec<_> = replies
                                .iter()
                                .map(|bytes| String::from_utf8_lossy(bytes))
                                .collect();
                            Prefix {
                                key: Some(text[0].trim().to_owned()).filter(|key| !key.is_empty()),
                                repeat_ms: text[1].trim().parse().ok(),
                                bindings: text[2]
                                    .lines()
                                    .filter_map(|line| {
                                        let mut rest = line;
                                        let mut word = || {
                                            rest = rest.trim_start_matches([' ', '\t']);
                                            let end = rest.find([' ', '\t']).unwrap_or(rest.len());
                                            let (word, next) = rest.split_at(end);
                                            rest = next;
                                            (!word.is_empty()).then_some(word)
                                        };
                                        if word()? != "bind-key" {
                                            return None;
                                        }
                                        let (mut repeat, mut table, mut key) = (false, None, None);
                                        for _ in 0..line.len() {
                                            match word()? {
                                                "-r" => repeat = true,
                                                "-T" => table = word(),
                                                other => {
                                                    key = Some(other);
                                                    break;
                                                }
                                            }
                                        }
                                        let (key, command) = (key?, rest.trim_matches([' ', '\t']));
                                        (table == Some("prefix") && !command.is_empty()).then(
                                            || Binding {
                                                key: key.into(),
                                                command: command.into(),
                                                repeat,
                                            },
                                        )
                                    })
                                    .collect(),
                            }
                        })),
                    );
                }
            }
            Event::Line(_) | Event::Writable => {}
        }
        for out in outgoing {
            let Out::Write(Channel::Control, mut bytes) = out else {
                panic!("unexpected tmux source effect")
            };
            bytes.push(b'\n');
            self.writes
                .push(0, bytes)
                .expect("tmux write byte count exhausted");
        }
        self.pump(state);
        self.offer(state);
        Ok(())
    }

    fn pump<E: From<Host>>(&mut self, state: &mut State<T, E>) {
        if self.ended || self.active.is_some() {
            return;
        }
        for _ in 0..self.calls.len() {
            let call = self.calls.pop_front().unwrap();
            let valid = self.adapter.session.is_some()
                && state.model().node(call.node).is_some()
                && (call.node == self.adapter.backend
                    || self.adapter.keys.key(call.node).is_some());
            if !valid {
                state.finish(
                    call.id,
                    (call.map)(Err(Failure {
                        code: "expired".into(),
                        message: "Tmux target is no longer in this source".into(),
                    })),
                );
                continue;
            }
            let mut replies = Vec::new();
            for line in [
                "show-options -gv prefix",
                "show-options -gv repeat-time",
                "list-keys -T prefix",
            ] {
                self.adapter.sent(Channel::Control, line.as_bytes());
                let serial = self.adapter.lines;
                let mut bytes = line.as_bytes().to_vec();
                bytes.push(b'\n');
                self.writes
                    .push(serial, bytes)
                    .expect("tmux write byte count exhausted");
                replies.push((serial, None));
            }
            self.active = Some(Active {
                call,
                replies,
                offered: false,
            });
            self.offer(state);
            return;
        }
    }

    fn offer<E: From<Host>>(&mut self, state: &mut State<T, E>) {
        if self.ended || self.blocked || self.pending.is_some() {
            return;
        }
        let Some((serial, _)) = self.writes.front() else {
            return;
        };
        if let Some(active) = self
            .active
            .as_mut()
            .filter(|a| a.replies.iter().any(|(line, _)| line == serial))
        {
            active.offered = true;
        }
        self.pending = Some(
            state.emit(
                Host {
                    source: self.source,
                    request: Request::Write,
                }
                .into(),
            ),
        );
    }

    fn end<E: From<Host>>(&mut self, reason: &str, state: &mut State<T, E>) {
        if self.ended {
            return;
        }
        self.ended = true;
        self.adapter.end(state.model());
        if let Some(active) = self.active.take() {
            state.finish(
                active.call.id,
                (active.call.map)(Err(Failure {
                    code: if active.offered {
                        "uncertain"
                    } else {
                        "expired"
                    }
                    .into(),
                    message: reason.into(),
                })),
            );
        }
        for call in self.calls.drain(..) {
            state.finish(
                call.id,
                (call.map)(Err(Failure {
                    code: "expired".into(),
                    message: reason.into(),
                })),
            );
        }
        if let Some(token) = self.pending {
            state.emit(
                Host {
                    source: self.source,
                    request: Request::Cancel(token),
                }
                .into(),
            );
        } else {
            self.writes.cancel();
        }
    }
}
