//! One read-only native terminal observation. Its owner executes writes and announces public fallback.
use super::binary::{self, Message, Protocol};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
    Version(u32),
    Encoding,
    Rejected(String),
    Malformed,
    Closed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Update {
    Write(Vec<u8>),
    /// Renderer output, not the pane program's original bytes or input-mode state.
    Frame {
        seq: u64,
        cols: u16,
        rows: u16,
        full: bool,
        bytes: Vec<u8>,
    },
    /// Close this native connection and announce the reason before using public reads.
    Fallback(Reason),
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Welcome,
    Frames(Option<u64>),
    Closed,
}

#[derive(Debug)]
pub struct Observer {
    protocol: Protocol,
    target: String,
    cols: u16,
    rows: u16,
    phase: Phase,
    pending: Vec<u8>,
}

impl Observer {
    /// Use the pane's server dimensions. No ownership, input or resize messages are available on this connection.
    pub fn new(
        protocol: Protocol,
        target: String,
        cols: u16,
        rows: u16,
        out: &mut Vec<Update>,
    ) -> Self {
        assert!(
            cols != 0 && rows != 0,
            "an observer needs nonzero server dimensions"
        );
        let mut bytes = Vec::new();
        protocol.hello(cols, rows, &mut bytes);
        out.push(Update::Write(bytes));
        Self {
            protocol,
            target,
            cols,
            rows,
            phase: Phase::Welcome,
            pending: Vec::new(),
        }
    }

    pub fn receive(&mut self, mut bytes: &[u8], out: &mut Vec<Update>) {
        for _ in 0..=bytes.len() {
            if matches!(self.phase, Phase::Closed) {
                return;
            }
            if self.pending.is_empty() {
                match self.protocol.read(bytes) {
                    Ok(Some((message, used))) => {
                        self.accept(message, out);
                        bytes = &bytes[used..];
                        continue;
                    }
                    Ok(None) => {
                        self.pending.extend_from_slice(bytes);
                        return;
                    }
                    Err(_) => {
                        self.fail(Reason::Malformed, out);
                        return;
                    }
                }
            }
            let total = match binary::size(&self.pending) {
                Ok(size) => size.unwrap_or(4),
                Err(_) => {
                    self.fail(Reason::Malformed, out);
                    return;
                }
            };
            let count = (total - self.pending.len()).min(bytes.len());
            self.pending.extend_from_slice(&bytes[..count]);
            bytes = &bytes[count..];
            if self.pending.len() < total {
                return;
            }
            if total == 4 {
                continue;
            }
            let frame = std::mem::take(&mut self.pending);
            match self.protocol.read(&frame) {
                Ok(Some((message, _))) => self.accept(message, out),
                _ => self.fail(Reason::Malformed, out),
            }
        }
        unreachable!("each observer receive iteration consumes bytes or returns");
    }

    /// Unexpected transport EOF. Deliberately hiding a pane simply drops its observer instead.
    pub fn end(&mut self, out: &mut Vec<Update>) {
        self.fail(
            if self.pending.is_empty() {
                Reason::Closed
            } else {
                Reason::Malformed
            },
            out,
        );
    }

    fn fail(&mut self, reason: Reason, out: &mut Vec<Update>) {
        if !matches!(self.phase, Phase::Closed) {
            self.phase = Phase::Closed;
            self.pending.clear();
            out.push(Update::Fallback(reason));
        }
    }

    fn accept(&mut self, message: Message<'_>, out: &mut Vec<Update>) {
        match (self.phase, message) {
            (
                Phase::Welcome,
                Message::Welcome {
                    version,
                    ansi,
                    error,
                },
            ) => {
                if version != self.protocol.0 {
                    self.fail(Reason::Version(version), out);
                } else if let Some(error) = error {
                    self.fail(Reason::Rejected(error.into()), out);
                } else if !ansi {
                    self.fail(Reason::Encoding, out);
                } else {
                    self.phase = Phase::Frames(None);
                    let mut bytes = Vec::new();
                    self.protocol.observe(&self.target, &mut bytes);
                    out.push(Update::Write(bytes));
                }
            }
            (
                Phase::Frames(last),
                Message::Frame {
                    seq,
                    cols,
                    rows,
                    full,
                    bytes,
                },
            ) => {
                if last.is_some_and(|last| seq <= last) {
                    return;
                }
                if (cols, rows) != (self.cols, self.rows)
                    || last.is_none() && !full
                    || last.is_some_and(|last| last.checked_add(1) != Some(seq))
                {
                    self.fail(Reason::Malformed, out);
                    return;
                }
                self.phase = Phase::Frames(Some(seq));
                out.push(Update::Frame {
                    seq,
                    cols,
                    rows,
                    full,
                    bytes: bytes.to_vec(),
                });
            }
            (Phase::Frames(_), Message::Other) => {}
            _ => self.fail(Reason::Malformed, out),
        }
    }
}
