//! Native input delivery. Verification and actual writes are separate host actions; completion is still staged by
//! the enclosing controller until its model commit. Resource/effect identities belong to that controller.
use super::Writes;
use helper::api::{Error, Input as Intent, Process};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Verify(Process),
    Write(usize),
    Complete {
        call: u64,
        result: Result<(), Error>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    Written(usize),
    Blocked,
    /// The actual checked-write boundary refused the guard without writing this attempt.
    Refused(Error),
    Failed(Error),
}

#[derive(Debug)]
struct Item {
    call: u64,
    guard: Option<Process>,
    ends: Vec<usize>,
    length: usize,
    order: u64,
}

#[derive(Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    Verify,
    Write(usize),
}

#[derive(Debug)]
pub struct Input {
    queue: Writes<Item>,
    empty: Option<Item>,
    serial: u64,
    typing: bool,
    phase: Phase,
    closing: Option<Error>,
}

fn error(code: &'static str) -> Error {
    Error {
        code,
        message: String::new(),
    }
}

impl Input {
    pub fn new(limit: usize) -> Self {
        Self {
            queue: Writes::new(limit),
            empty: None,
            serial: 0,
            typing: false,
            phase: Phase::Idle,
            closing: None,
        }
    }
    pub fn input(&mut self, call: u64, bytes: Vec<u8>, out: &mut Vec<Action>) {
        let ends = vec![bytes.len()];
        self.push(call, bytes, None, ends, out);
    }
    pub fn keys(&mut self, call: u64, process: Process, input: &[Intent], out: &mut Vec<Action>) {
        let mut bytes = Vec::new();
        let mut ends = Vec::new();
        for intent in input {
            let encoded = Intent::bytes(std::slice::from_ref(intent));
            if !encoded.is_empty() {
                bytes.extend(encoded);
                ends.push(bytes.len());
            }
        }
        self.push(call, bytes, Some(process), ends, out);
    }
    fn push(
        &mut self,
        call: u64,
        bytes: Vec<u8>,
        guard: Option<Process>,
        ends: Vec<usize>,
        out: &mut Vec<Action>,
    ) {
        let failure = self
            .closing
            .clone()
            .or_else(|| (guard.is_some() && self.typing).then(|| error("agent_changed")));
        if let Some(failure) = failure {
            out.push(Action::Complete {
                call,
                result: Err(failure),
            });
            return;
        }
        if bytes.is_empty() && guard.is_none() {
            out.push(Action::Complete {
                call,
                result: Ok(()),
            });
            return;
        }
        self.serial = self
            .serial
            .checked_add(1)
            .expect("input admission counter exhausted");
        let guarded = guard.is_some();
        let item = Item {
            call,
            guard,
            ends,
            length: bytes.len(),
            order: self.serial,
        };
        match self.queue.push(item, bytes) {
            Ok(empty) => {
                if let Some(item) = empty {
                    assert!(
                        self.empty.replace(item).is_none(),
                        "two empty typists queued"
                    );
                }
                self.typing |= guarded;
            }
            Err(_) => out.push(Action::Complete {
                call,
                result: Err(error("input_unavailable")),
            }),
        }
    }
    fn front(&self) -> Option<(&Item, &[u8])> {
        let queued = self.queue.front();
        if let Some(empty) = &self.empty
            && queued.is_none_or(|(item, _)| empty.order < item.order)
        {
            return Some((empty, &[]));
        }
        queued
    }
    fn take(&mut self) -> (Item, usize) {
        let order = self
            .front()
            .expect("input completion without a pending item")
            .0
            .order;
        if self.empty.as_ref().is_some_and(|item| item.order == order) {
            (self.empty.take().unwrap(), 0)
        } else {
            self.queue.discard().unwrap()
        }
    }
    fn finish(
        &mut self,
        (item, written): (Item, usize),
        result: Result<(), Error>,
        out: &mut Vec<Action>,
    ) {
        if item.guard.is_some() {
            assert!(self.typing, "guarded input lost its typist");
            self.typing = false;
        }
        let result = result.map_err(|failure| {
            if written == 0 || failure.code == "uncertain" {
                return failure;
            }
            Error {
                code: "uncertain",
                message: if failure.message.is_empty() {
                    failure.code.into()
                } else {
                    failure.message
                },
            }
        });
        out.push(Action::Complete {
            call: item.call,
            result,
        });
    }
    fn cancel(&mut self, failure: Error, out: &mut Vec<Action>) {
        let mut items = self.queue.cancel();
        if let Some(item) = self.empty.take() {
            items.push((item, 0));
        }
        items.sort_by_key(|(item, _)| item.order);
        for item in items {
            self.finish(item, Err(failure.clone()), out);
        }
    }
    fn write(&mut self, out: &mut Vec<Action>) {
        let (item, bytes) = self.front().expect("write without pending input");
        if bytes.is_empty() {
            let item = self.take();
            self.finish(item, Ok(()), out);
            return;
        }
        let written = item.length - bytes.len();
        let next = item.ends.partition_point(|end| *end <= written);
        let length = item.ends[next] - written;
        assert!(
            length > 0 && length <= bytes.len(),
            "invalid native input intent boundary"
        );
        self.phase = Phase::Write(length);
        out.push(Action::Write(length));
    }
    /// Duplicate readiness while verification/a write is outstanding is harmless.
    pub fn ready(&mut self, out: &mut Vec<Action>) {
        if !self.writable() {
            return;
        }
        if let Some(guard) = self.front().unwrap().0.guard.clone() {
            self.phase = Phase::Verify;
            out.push(Action::Verify(guard));
        } else {
            self.write(out);
        }
    }
    pub fn verified(&mut self, result: Result<(), Error>, out: &mut Vec<Action>) {
        assert_eq!(
            self.phase,
            Phase::Verify,
            "verification result without pending verification"
        );
        self.phase = Phase::Idle;
        if self.closing.is_some() {
            return;
        }
        match result {
            Ok(()) => self.write(out),
            Err(failure) => {
                let item = self.take();
                self.finish(item, Err(failure), out);
            }
        }
    }
    pub fn written(&mut self, progress: Progress, out: &mut Vec<Action>) {
        let Phase::Write(length) = self.phase else {
            panic!("write result without pending write");
        };
        self.phase = Phase::Idle;
        match progress {
            Progress::Written(count) => {
                assert!(count <= length, "write result exceeds issued intent");
                if count == 0 {
                    self.cancel(error("input_closed"), out);
                } else if let Some(item) = self.queue.advance(count) {
                    let written = item.length;
                    self.finish((item, written), Ok(()), out);
                }
            }
            Progress::Blocked => {}
            Progress::Refused(failure) => {
                assert!(
                    self.front().unwrap().0.guard.is_some(),
                    "guard refusal for ordinary input"
                );
                let item = self.take();
                self.finish(item, Err(failure), out);
            }
            Progress::Failed(failure) => self.cancel(failure, out),
        }
        if let Some(failure) = self.closing.clone() {
            self.cancel(failure, out);
        }
    }
    /// Close never settles a write whose host result is still outstanding.
    pub fn close(&mut self, failure: Error, out: &mut Vec<Action>) {
        let failure = self.closing.get_or_insert(failure).clone();
        if !matches!(self.phase, Phase::Write(_)) {
            self.cancel(failure, out);
        }
    }
    pub fn writable(&self) -> bool {
        self.closing.is_none() && self.phase == Phase::Idle && self.front().is_some()
    }
    /// No unsettled write can still deliver bytes. Verification alone never types.
    pub fn settled(&self) -> bool {
        !matches!(self.phase, Phase::Write(_))
    }
    /// Borrow only while dispatching this write, before the next state transition.
    pub fn data(&self) -> &[u8] {
        let Phase::Write(length) = self.phase else {
            panic!("input bytes requested without pending write");
        };
        &self.front().unwrap().1[..length]
    }
    pub fn retained(&self) -> usize {
        self.queue.retained()
    }
}
