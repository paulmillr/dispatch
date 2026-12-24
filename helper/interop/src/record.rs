//! Client receive evidence, written only when capture is enabled. The caller supplies the authenticated transport
//! outcome and the selected peer after routing; a packet's source address alone is never authentication evidence.

use std::{io::{self, Write}, net::SocketAddr};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Received {
    pub at: u64,
    pub from: SocketAddr,
    pub seq: Option<u64>,
    pub authenticated: bool,
    pub fresh: bool,
    pub peer: SocketAddr,
    pub moved: bool,
    pub number: u64,
}

/// One complete JSONL line per write, with session-relative milliseconds and no key or terminal contents.
pub fn receive(out: &mut impl Write, event: Received) -> io::Result<()> {
    let Received { at, from, seq, authenticated, fresh, peer, moved, number } = event;
    let seq = seq.map_or_else(|| "null".into(), |n| n.to_string());
    out.write_all(format!(
        "{{\"event\":\"receive\",\"at_ms\":{at},\"from\":\"{from}\",\"seq\":{seq},\"authenticated\":{authenticated},\"fresh\":{fresh},\"peer\":\"{peer}\",\"moved\":{moved},\"state\":{number}}}\n"
    ).as_bytes())
}

#[cfg(test)]
#[path = "record.test.rs"]
mod tests;
