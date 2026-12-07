//! Optional observation of pure engine operations. Events borrow only for the callback; retaining data or writing
//! it is the caller's responsibility. No encryption, compression or transport framing is exposed here.

use super::{Config, Invalid, Message};

pub struct Event<'a, L, R> {
    /// The operation's supplied monotonic clock, in milliseconds.
    pub now: u64,
    pub action: Action<'a, L, R>,
}

pub enum Action<'a, L, R> {
    /// Original configuration and state zero, emitted by the observed constructor before any edit.
    Open { config: &'a Config, local: &'a L, remote: &'a R },
    /// An edit guard just committed, including an edit that left the state unchanged.
    Local(&'a L),
    /// One complete decoded instruction, after processing, including a rejected diff.
    Receive { message: &'a Message, result: Result<Option<u64>, Invalid> },
    /// A complete poll, including no output. Encoding or transport may subsequently refuse the instruction.
    Poll { srtt: f64, rto: u64, message: Option<&'a Message> },
    /// An explicit wake call; internal wake-ups belong to their Receive or Poll operation.
    Wake,
    Shutdown,
}

pub(super) type Observer<L, R> = Option<Box<dyn for<'a> FnMut(Event<'a, L, R>)>>;

pub(super) fn emit<L, R>(observer: &mut Observer<L, R>, now: u64, action: Action<'_, L, R>) {
    if let Some(callback) = observer {
        callback(Event { now, action });
    }
}
