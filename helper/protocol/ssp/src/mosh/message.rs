//! mosh's sync message (spec 5): protobuf fields 1 version (always 2), 2 base, 3 target, 4 ack, 5 floor, 6 diff,
//! 7 padding. Written as stock peers write it (all seven fields in order, zeros and empties included); read in any
//! order, missing fields as zero or empty, unknown fields skipped.

use crate::proto::{self, Fields, Value};
use crate::sync::Message;

pub const VERSION: u64 = 2;

/// Why a decompressed message was not a sync message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bad {
    Malformed,
    /// A protocol version other than 2.
    Version(u64),
}

pub fn encode(m: &Message, padding: &[u8], out: &mut Vec<u8>) {
    for (field, value) in (1..).zip([VERSION, m.base, m.target, m.ack, m.floor]) {
        proto::uint(out, field, value);
    }
    proto::bytes(out, 6, &m.diff);
    proto::bytes(out, 7, padding);
}

/// The message and its padding.
pub fn decode(data: &[u8]) -> Result<(Message, &[u8]), Bad> {
    let (mut numbers, mut diff, mut padding) = ([0u64; 5], &[][..], &[][..]);
    for field in Fields(data) {
        match field.map_err(|_| Bad::Malformed)? {
            (n @ 1..=5, Value::Varint(v)) => numbers[n as usize - 1] = v,
            (6, Value::Bytes(b)) => diff = b,
            (7, Value::Bytes(b)) => padding = b,
            (1..=7, _) => return Err(Bad::Malformed),
            _ => {}
        }
    }
    let [version, base, target, ack, floor] = numbers;
    if version != VERSION {
        return Err(Bad::Version(version));
    }
    Ok((Message { base, target, ack, floor, diff: diff.to_vec() }, padding))
}

#[cfg(test)]
#[path = "message.test.rs"]
mod tests;
