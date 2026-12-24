//! Input and process inspection for one immutable owned PTY lifetime. The enclosing machine owns the model,
//! resource allocation and commit; the host alone executes jobs and checked writes.
//!
//! ```
//! use dispatch_protocol_mux::control::{State, native::{Event, Host, Port, Reply}};
//! use helper::api::Error;
//! let mut state: State<Reply, Host> = State::new();
//! let mut port = Port::new(1, 2, None, 8192);
//! port.advance(Event::End(Error { code: "expired", message: String::new() }), &mut state);
//! let step = state.commit();
//! assert!(port.settled());
//! ```
use super::{
    State,
    input::{self, Input},
    probe::{self, Probe},
};
use helper::api::{Error, Input as Intent, Process};
use std::{collections::BTreeMap, io};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Unit(Result<(), Error>),
    Process(Result<Process, Error>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub resource: u64,
    pub request: Request,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Process(u32),
    Foreground(u64),
    Match(Vec<Process>),
    /// Borrow data(token) only while dispatching. A guard requires process/TTY verification at the actual write.
    Write {
        length: usize,
        process: Option<Process>,
    },
    /// Committed notification, with no result: publish this matching binding removal before its completion.
    Unbound(Process),
}

#[derive(Debug)]
pub enum Output {
    Process(io::Result<Process>),
    Foreground(io::Result<Vec<u8>>),
    Matched(Vec<usize>),
    Written(input::Progress),
}

#[derive(Debug)]
pub enum Event {
    Input {
        call: u64,
        bytes: Vec<u8>,
    },
    Keys {
        call: u64,
        process: Process,
        input: Vec<Intent>,
    },
    Control(u64),
    Check {
        call: u64,
        process: Process,
    },
    Binding(Option<Process>),
    Ready,
    End(Error),
    Result {
        token: u64,
        output: Output,
    },
}

#[derive(Debug)]
enum Purpose {
    Control(u64),
    Check(u64, Process),
    Typing(Process),
}
#[derive(Debug)]
struct Query {
    probe: Probe,
    purpose: Purpose,
    active: bool,
}
#[derive(Debug)]
enum Kind {
    Process,
    Foreground,
    Matched,
}
#[derive(Debug)]
enum Pending {
    Query(Box<Query>, Kind),
    Alive {
        call: u64,
        process: Process,
        failure: Error,
        active: bool,
    },
    Write,
}

#[derive(Debug)]
pub struct Port {
    resource: u64,
    pid: u32,
    tty: Option<u64>,
    owner: Option<Process>,
    control: Option<Process>,
    bound: Option<Process>,
    input: Input,
    pending: BTreeMap<u64, Pending>,
    live: bool,
}

fn error(code: &'static str) -> Error {
    Error {
        code,
        message: String::new(),
    }
}
fn failure(value: io::Error) -> Error {
    Error {
        code: "io_failure",
        message: value.to_string(),
    }
}

impl Port {
    /// Resource names one owned lifetime, never a native fd. A replacement must use a fresh resource handle.
    pub fn new(resource: u64, pid: u32, tty: Option<u64>, limit: usize) -> Self {
        Self {
            resource,
            pid,
            tty,
            owner: None,
            control: None,
            bound: None,
            input: Input::new(limit),
            pending: BTreeMap::new(),
            live: true,
        }
    }

    fn issue<T, E: From<Host>>(
        &mut self,
        request: Request,
        pending: Pending,
        state: &mut State<T, E>,
    ) {
        let token = state.emit(
            Host {
                resource: self.resource,
                request,
            }
            .into(),
        );
        assert!(
            self.pending.insert(token, pending).is_none(),
            "native effect token reused"
        );
    }

    fn start<T: From<Reply>, E: From<Host>>(&mut self, purpose: Purpose, state: &mut State<T, E>) {
        let goal = match &purpose {
            Purpose::Control(_) => probe::Goal::Control,
            Purpose::Check(_, process) => probe::Goal::Check {
                process: process.clone(),
                exclusive: false,
            },
            Purpose::Typing(process) => probe::Goal::Check {
                process: process.clone(),
                exclusive: true,
            },
        };
        let mut actions = Vec::new();
        let probe = Probe::new(
            self.pid,
            self.owner.clone(),
            self.control.clone(),
            goal,
            &mut actions,
        );
        self.queried(
            Box::new(Query {
                probe,
                purpose,
                active: true,
            }),
            actions,
            state,
        );
    }

    fn queried<T: From<Reply>, E: From<Host>>(
        &mut self,
        query: Box<Query>,
        actions: Vec<probe::Action>,
        state: &mut State<T, E>,
    ) {
        let mut next = None;
        for action in actions {
            let request = match action {
                probe::Action::Process(pid) => Some((Request::Process(pid), Kind::Process)),
                probe::Action::Foreground(tty) => {
                    Some((Request::Foreground(tty), Kind::Foreground))
                }
                probe::Action::Match(members) => Some((Request::Match(members), Kind::Matched)),
                probe::Action::Observed(root) => {
                    self.owner.get_or_insert(root);
                    None
                }
                probe::Action::Complete(result) => {
                    match &query.purpose {
                        Purpose::Control(call) => {
                            if let Ok(process) = &result {
                                self.control = Some(process.clone());
                            }
                            state.finish(*call, Reply::Process(result).into());
                        }
                        Purpose::Check(call, process) => match result {
                            Ok(_) => state.finish(*call, Reply::Unit(Ok(())).into()),
                            Err(failure) => self.issue(
                                Request::Process(process.pid),
                                Pending::Alive {
                                    call: *call,
                                    process: process.clone(),
                                    failure,
                                    active: true,
                                },
                                state,
                            ),
                        },
                        Purpose::Typing(process) => {
                            let guard = result.as_ref().ok().map(|_| process.clone());
                            let mut actions = Vec::new();
                            self.input.verified(result.map(|_| ()), &mut actions);
                            self.typed(actions, guard, state);
                        }
                    }
                    None
                }
            };
            if let Some(request) = request {
                assert!(
                    next.replace(request).is_none(),
                    "native probe issued two jobs"
                );
            }
        }
        if let Some((request, kind)) = next {
            self.issue(request, Pending::Query(query, kind), state);
        }
    }

    fn typed<T: From<Reply>, E: From<Host>>(
        &mut self,
        actions: Vec<input::Action>,
        guard: Option<Process>,
        state: &mut State<T, E>,
    ) {
        for action in actions {
            match action {
                input::Action::Verify(process) => self.start(Purpose::Typing(process), state),
                input::Action::Write(length) => self.issue(
                    Request::Write {
                        length,
                        process: guard.clone(),
                    },
                    Pending::Write,
                    state,
                ),
                input::Action::Complete { call, result } => {
                    state.finish(call, Reply::Unit(result).into())
                }
            }
        }
    }

    fn received<T: From<Reply>, E: From<Host>>(
        &mut self,
        token: u64,
        output: Output,
        state: &mut State<T, E>,
    ) {
        let pending = self
            .pending
            .remove(&token)
            .expect("unknown native effect token");
        match (pending, output) {
            (Pending::Query(mut query, Kind::Process), Output::Process(result)) => {
                if !query.active {
                    return;
                }
                let result = result.map_err(failure).and_then(|root| {
                    if root.pid == self.pid
                        && self.tty.is_none_or(|tty| tty == root.tty)
                        && self
                            .owner
                            .as_ref()
                            .is_none_or(|owner| probe::owns(owner, &root))
                    {
                        Ok(root)
                    } else {
                        Err(error(if matches!(query.purpose, Purpose::Control(_)) {
                            "control_process_unavailable"
                        } else {
                            "agent_changed"
                        }))
                    }
                });
                let mut actions = Vec::new();
                query.probe.process(result, &mut actions);
                self.queried(query, actions, state);
            }
            (Pending::Query(mut query, Kind::Foreground), Output::Foreground(result)) => {
                if !query.active {
                    return;
                }
                let mut actions = Vec::new();
                query
                    .probe
                    .foreground(result.map_err(failure), &mut actions);
                self.queried(query, actions, state);
            }
            (Pending::Query(mut query, Kind::Matched), Output::Matched(indices)) => {
                if !query.active {
                    return;
                }
                let mut actions = Vec::new();
                query.probe.matched(indices, &mut actions);
                self.queried(query, actions, state);
            }
            (
                Pending::Alive {
                    call,
                    process,
                    failure,
                    active,
                },
                Output::Process(result),
            ) => {
                if !active {
                    return;
                }
                let ended = match result {
                    Ok(current) => !probe::same(&process, &current),
                    Err(failure) => {
                        failure.kind() == io::ErrorKind::NotFound && process.pid != self.pid
                    }
                };
                if ended
                    && self
                        .bound
                        .as_ref()
                        .is_some_and(|bound| probe::same(bound, &process))
                {
                    self.bound = None;
                    state.emit(
                        Host {
                            resource: self.resource,
                            request: Request::Unbound(process),
                        }
                        .into(),
                    );
                }
                state.finish(call, Reply::Unit(Err(failure)).into());
            }
            (Pending::Write, Output::Written(progress)) => {
                let mut actions = Vec::new();
                self.input.written(progress, &mut actions);
                self.typed(actions, None, state);
            }
            _ => panic!("native host result has the wrong kind"),
        }
    }

    pub fn advance<T: From<Reply>, E: From<Host>>(
        &mut self,
        event: Event,
        state: &mut State<T, E>,
    ) {
        let mut actions = Vec::new();
        match event {
            Event::Input { call, bytes } => {
                if self.live {
                    self.input.input(call, bytes, &mut actions);
                } else {
                    state.finish(call, Reply::Unit(Err(error("input_unavailable"))).into());
                }
            }
            Event::Keys {
                call,
                process,
                input,
            } => {
                if self.live {
                    self.input.keys(call, process, &input, &mut actions);
                } else {
                    state.finish(call, Reply::Unit(Err(error("agent_changed"))).into());
                }
            }
            Event::Control(call) => {
                if self.live {
                    self.start(Purpose::Control(call), state);
                } else {
                    state.finish(call, Reply::Process(Err(error("expired"))).into());
                }
            }
            Event::Check { call, process } => {
                if self.live {
                    self.start(Purpose::Check(call, process), state);
                } else {
                    state.finish(call, Reply::Unit(Err(error("expired"))).into());
                }
            }
            Event::Binding(process) => {
                if self.live {
                    self.bound = process;
                }
            }
            Event::Ready => self.input.ready(&mut actions),
            Event::End(failure) => {
                if !self.live {
                    return;
                }
                self.live = false;
                self.input.close(failure, &mut actions);
                for pending in self.pending.values_mut() {
                    match pending {
                        Pending::Query(query, _) => {
                            assert!(query.active, "native query retired twice");
                            query.active = false;
                            match &query.purpose {
                                Purpose::Control(call) => state
                                    .finish(*call, Reply::Process(Err(error("expired"))).into()),
                                Purpose::Check(call, _) => {
                                    state.finish(*call, Reply::Unit(Err(error("expired"))).into())
                                }
                                Purpose::Typing(_) => {}
                            }
                        }
                        Pending::Alive {
                            call,
                            failure,
                            active,
                            ..
                        } => {
                            assert!(*active, "native liveness query retired twice");
                            *active = false;
                            state.finish(*call, Reply::Unit(Err(failure.clone())).into());
                        }
                        Pending::Write => {}
                    }
                }
            }
            Event::Result { token, output } => self.received(token, output, state),
        }
        self.typed(actions, None, state);
    }

    pub fn writable(&self) -> bool {
        self.input.writable()
    }
    /// The owner may release this resource only after retirement and every issued effect has settled.
    pub fn settled(&self) -> bool {
        !self.live && self.pending.is_empty() && self.input.settled()
    }
    pub fn data(&self, token: u64) -> &[u8] {
        assert!(
            matches!(self.pending.get(&token), Some(Pending::Write)),
            "native input requested for a non-write token"
        );
        self.input.data()
    }
}
