//! Native foreground queries. The producer supplies real process/job results and host harness-match indices;
//! resource lifetimes, independent liveness checks and committed app results stay with that producer.
use helper::{
    api::{Error, Process},
    json::Data,
    wire::body,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Goal {
    Control,
    Check { process: Process, exclusive: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Process(u32),
    Foreground(u64),
    Match(Vec<Process>),
    Observed(Process),
    Complete(Result<Process, Error>),
}

#[derive(Debug)]
enum Phase {
    Root,
    Foreground(Process),
    Match(Vec<Process>),
    Confirm(Process),
    Finished,
}

#[derive(Debug)]
pub struct Probe {
    pid: u32,
    owner: Option<Process>,
    control: Option<Process>,
    goal: Goal,
    phase: Phase,
}

fn error(code: &'static str) -> Error {
    Error {
        code,
        message: String::new(),
    }
}
pub(super) fn owns(left: &Process, right: &Process) -> bool {
    left.pid == right.pid && left.start == right.start && left.tty == right.tty
}
pub(super) fn same(left: &Process, right: &Process) -> bool {
    owns(left, right) && left.executable == right.executable
}

impl Probe {
    pub fn new(
        pid: u32,
        owner: Option<Process>,
        control: Option<Process>,
        goal: Goal,
        out: &mut Vec<Action>,
    ) -> Self {
        out.push(Action::Process(pid));
        Self {
            pid,
            owner,
            control,
            goal,
            phase: Phase::Root,
        }
    }
    fn accept(&mut self, process: &Process, out: &mut Vec<Action>) -> bool {
        if process.pid != self.pid
            || self
                .owner
                .as_ref()
                .is_some_and(|owner| !owns(owner, process))
        {
            return false;
        }
        if self.owner.is_none() {
            self.owner = Some(process.clone());
            out.push(Action::Observed(process.clone()));
        }
        true
    }
    fn finish(&mut self, result: Result<Process, Error>, out: &mut Vec<Action>) {
        self.phase = Phase::Finished;
        out.push(Action::Complete(result));
    }
    pub fn process(&mut self, result: Result<Process, Error>, out: &mut Vec<Action>) {
        match std::mem::replace(&mut self.phase, Phase::Finished) {
            Phase::Root => match result {
                Err(failure) => self.finish(Err(failure), out),
                Ok(root) => {
                    let valid = match &self.goal {
                        Goal::Control => self.accept(&root, out),
                        Goal::Check { .. } => {
                            root.pid == self.pid
                                && self.owner.as_ref().is_some_and(|owner| owns(owner, &root))
                        }
                    };
                    if valid {
                        out.push(Action::Foreground(root.tty));
                        self.phase = Phase::Foreground(root);
                    } else {
                        self.finish(
                            Err(error(match self.goal {
                                Goal::Control => "control_process_unavailable",
                                Goal::Check { .. } => "agent_changed",
                            })),
                            out,
                        );
                    }
                }
            },
            Phase::Confirm(candidate) => {
                let result = result.and_then(|root| {
                    (self.accept(&root, out)
                        && candidate.tty == root.tty
                        && candidate.group == root.foreground
                        && candidate.foreground == root.foreground)
                        .then_some(candidate)
                        .ok_or_else(|| error("control_process_unavailable"))
                });
                self.finish(result, out);
            }
            _ => panic!("process result in a non-process phase"),
        }
    }
    pub fn foreground(&mut self, result: Result<Vec<u8>, Error>, out: &mut Vec<Action>) {
        let Phase::Foreground(root) = std::mem::replace(&mut self.phase, Phase::Finished) else {
            panic!("foreground result without a pending group query");
        };
        let result = result.and_then(|bytes| {
            let value = body::decode_plain(&bytes)?;
            if root.foreground <= 1
                || value.get("group").and_then(Data::signed) != Some(root.foreground.into())
            {
                return Err(error("agent_changed"));
            }
            let members = value
                .get("processes")
                .and_then(Data::array)
                .ok_or_else(|| error("foreground_missing"))?
                .map(|value| Process::read(value).ok_or_else(|| error("process_identity_invalid")))
                .collect::<Result<Vec<_>, _>>()?;
            if members.iter().any(|process| {
                process.tty != root.tty
                    || process.group != root.foreground
                    || process.foreground != root.foreground
            }) {
                return Err(error("agent_changed"));
            }
            Ok(members)
        });
        match result {
            Err(failure) => self.finish(Err(failure), out),
            Ok(members) => match self.goal {
                Goal::Control => {
                    if let [candidate] = members.as_slice() {
                        self.phase = Phase::Confirm(candidate.clone());
                        out.push(Action::Process(self.pid));
                    } else {
                        self.finish(Err(error("control_process_unavailable")), out);
                    }
                }
                Goal::Check { .. } => {
                    out.push(Action::Match(members.clone()));
                    self.phase = Phase::Match(members);
                }
            },
        }
    }
    pub fn matched(&mut self, indices: Vec<usize>, out: &mut Vec<Action>) {
        let Phase::Match(members) = std::mem::replace(&mut self.phase, Phase::Finished) else {
            panic!("harness result without a pending match query");
        };
        let Goal::Check {
            process: expected,
            exclusive,
        } = &self.goal
        else {
            unreachable!("Control requested a harness match");
        };
        let mut matching: Vec<_> = indices
            .iter()
            .map(|index| {
                members
                    .get(*index)
                    .expect("harness matched a foreign process")
            })
            .collect();
        if let Some(control) = &self.control
            && let Some(current) = members.iter().find(|process| same(control, process))
            && !matching.iter().any(|process| same(process, current))
        {
            matching.push(current);
        }
        let result = (matching.iter().any(|current| same(current, expected))
            && (!exclusive || matching.len() == 1))
            .then(|| expected.clone())
            .ok_or_else(|| error("agent_changed"));
        self.finish(result, out);
    }
}
