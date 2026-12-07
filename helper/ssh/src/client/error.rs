/// Result codes for helper-owned SSH and imported-key signing.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    Ok = 0,
    /// The server refused this credential; others may still work.
    AuthFailed = 1,
    /// TCP or socket failure (unreachable, reset).
    Network = -1,
    Timeout = -2,
    HostKeyRejected = -3,
    /// SSH protocol error, or the connection closed mid-operation.
    Protocol = -4,
    InvalidKey = -5,
    WrongPassphrase = -6,
    Cancelled = -7,
    Unsupported = -8,
    /// The connection is closed.
    Closed = -9,
    /// The remote refused the channel request (exec).
    Refused = -10,
    /// Name resolution found no address for the host.
    HostNotFound = -11,
    /// Nothing accepted the TCP connection on the port.
    ConnectionRefused = -12,
    /// No route to the host from this network (also: Local Network access denied on iOS).
    Unreachable = -13,
    /// The host did not answer the TCP connection before the deadline.
    NoAnswer = -14,
    /// A rekey presented another host key or algorithm than the connection's first exchange: the connection ended.
    HostKeyChanged = -15,
    /// The server offers nothing the engine accepts (too old for a safe connection, or no algorithm in common): final for
    /// the host; the message is one sentence saying what to do (upstream SSHTransportError.incompatibleServer).
    Incompatible = -16,
}

#[derive(Debug)]
pub struct Failure {
    pub code: Code,
    pub message: String,
}

impl Failure {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Failure { code, message: message.into() }
    }
}

impl Code {
    /// The engine's code over the C ABI (an unknown one: a protocol error).
    pub fn from_raw(code: i32) -> Code {
        use Code::*;
        [Ok, AuthFailed, Network, Timeout, HostKeyRejected, Protocol, InvalidKey, WrongPassphrase, Cancelled, Unsupported, Closed,
         Refused, HostNotFound, ConnectionRefused, Unreachable, NoAnswer, HostKeyChanged, Incompatible].into_iter().find(|c| *c as i32 == code).unwrap_or(Protocol)
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}
