//! Pure control primitives. Write completion records byte delivery, never a committed app command result.
use crate::{Event, Model, Version};
use std::collections::VecDeque;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub code: String,
    pub message: String,
}

/// A backend's own prefix key table. The app interprets the native key and command strings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Prefix {
    pub key: Option<String>,
    pub repeat_ms: Option<u64>,
    pub bindings: Vec<Binding>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub key: String,
    pub command: String,
    pub repeat: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion<T> {
    pub call: u64,
    pub version: Version,
    pub value: T,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Effect<E> {
    pub token: u64,
    pub value: E,
}

/// State has already committed when its step is returned. Publish it before forwarding its completed calls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step<T, E> {
    pub version: Version,
    pub events: Vec<Event>,
    pub effects: Vec<Effect<E>>,
    pub completed: Vec<Completion<T>>,
}

/// Producers share the host's actual model and result queues; a native host can lend these without another model.
pub trait Context<T, E> {
    fn model(&mut self) -> &mut Model;
    fn emit(&mut self, value: E) -> u64;
    fn finish(&mut self, call: u64, value: T);
}

/// A commit barrier shared by the producers: their result type stays opaque to the tree model.
#[derive(Debug)]
pub struct State<T, E> {
    model: Model,
    pending: Vec<(u64, T)>,
    effects: Vec<Effect<E>>,
    serial: u64,
}

impl<T, E> Default for State<T, E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, E> State<T, E> {
    pub fn new() -> Self {
        Self {
            model: Model::new(),
            pending: Vec::new(),
            effects: Vec::new(),
            serial: 0,
        }
    }
    pub fn model(&mut self) -> &mut Model {
        &mut self.model
    }
    /// Stage a host effect. Its token is separate from calls/resources and never reused in this machine.
    pub fn emit(&mut self, value: E) -> u64 {
        self.serial = self
            .serial
            .checked_add(1)
            .expect("host effect counter exhausted");
        self.effects.push(Effect {
            token: self.serial,
            value,
        });
        self.serial
    }
    /// Stage only a producer-confirmed result (a write acknowledgement alone cannot confirm a native mutation).
    pub fn finish(&mut self, call: u64, value: T) {
        assert!(
            !self.pending.iter().any(|(id, _)| *id == call),
            "command completed twice in one step"
        );
        self.pending.push((call, value));
    }
    pub fn commit(&mut self) -> Step<T, E> {
        self.model.commit();
        let version = self.model.version();
        Step {
            version,
            events: self.model.events(),
            effects: std::mem::take(&mut self.effects),
            completed: self
                .pending
                .drain(..)
                .map(|(call, value)| Completion {
                    call,
                    version,
                    value,
                })
                .collect(),
        }
    }
}

impl<T, E> Context<T, E> for State<T, E> {
    fn model(&mut self) -> &mut Model { State::model(self) }
    fn emit(&mut self, value: E) -> u64 { State::emit(self, value) }
    fn finish(&mut self, call: u64, value: T) { State::finish(self, call, value) }
}

#[derive(Debug)]
struct Write<T> {
    value: T,
    bytes: Vec<u8>,
    at: usize,
}

/// A bounded byte FIFO with opaque per-item metadata (a request token, process guard, or native query).
#[derive(Debug)]
pub struct Writes<T> {
    pending: VecDeque<Write<T>>,
    retained: usize,
    limit: usize,
}

impl<T> Writes<T> {
    pub fn new(limit: usize) -> Self {
        Self {
            pending: VecDeque::new(),
            retained: 0,
            limit,
        }
    }
    /// Empty input returns immediately; nonempty input returns Err(metadata) when it exceeds the budget.
    pub fn push(&mut self, value: T, bytes: Vec<u8>) -> Result<Option<T>, T> {
        if bytes.is_empty() {
            return Ok(Some(value));
        }
        if bytes.len() > self.limit - self.retained {
            return Err(value);
        }
        self.retained += bytes.len();
        self.pending.push_back(Write {
            value,
            bytes,
            at: 0,
        });
        Ok(None)
    }
    /// The unacknowledged part of the first item. A host can write this borrowed slice without copying it.
    pub fn front(&self) -> Option<(&T, &[u8])> {
        self.pending
            .front()
            .map(|write| (&write.value, &write.bytes[write.at..]))
    }
    /// Retained buffers, including the written prefix of the current item, until its whole write completes.
    pub fn retained(&self) -> usize {
        self.retained
    }
    /// Report a successful short/full write; metadata returns only when every byte of that item is acknowledged.
    pub fn advance(&mut self, count: usize) -> Option<T> {
        let write = self
            .pending
            .front_mut()
            .expect("write acknowledgement without pending input");
        assert!(
            count <= write.bytes.len() - write.at,
            "write acknowledgement exceeds pending bytes"
        );
        write.at += count;
        if write.at < write.bytes.len() {
            return None;
        }
        self.discard().map(|(value, _)| value)
    }
    /// Retire only the front item, reporting known progress without crediting its unwritten bytes.
    pub fn discard(&mut self) -> Option<(T, usize)> {
        let write = self.pending.pop_front()?;
        self.retained -= write.bytes.len();
        Some((write.value, write.at))
    }
    /// Cancel the queue with each item's actual byte progress. Its caller decides how to report uncertainty.
    pub fn cancel(&mut self) -> Vec<(T, usize)> {
        std::iter::from_fn(|| self.discard()).collect()
    }
}

#[cfg(all(test, feature = "control"))]
pub(crate) mod testing;

#[cfg(feature = "control")]
pub mod input;

#[cfg(feature = "control")]
pub mod probe;

#[cfg(feature = "control")]
pub mod native;
