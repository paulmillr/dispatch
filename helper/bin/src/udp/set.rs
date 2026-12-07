//! Sets of small positive numbers (distances back from a known largest number, e.g. the datagrams an ack covers),
//! encoded the smallest of three ways, which a 1-byte tag names: runs (lengths of alternating present and absent
//! runs from 1, present first), deltas (gaps between members), or a bitmap (bit i of byte i/8 is member i+1).
//! Runs win when members cluster (little loss), the bitmap when about half are present, deltas when few are.

use crate::udp::frame::{Reader, varint};

const RUNS: u8 = 0;
const DELTAS: u8 = 1;
const BITMAP: u8 = 2;

/// Appends `members` (ascending, each at least 1), as the smallest encoding.
pub fn encode(members: &[u64], out: &mut Vec<u8>) {
    let mut best: Option<Vec<u8>> = None;
    for tag in [RUNS, DELTAS, BITMAP] {
        let mut candidate = vec![tag];
        write(tag, members, &mut candidate);
        if best.as_ref().is_none_or(|b| candidate.len() < b.len()) {
            best = Some(candidate);
        }
    }
    out.extend(best.unwrap());
}

fn write(tag: u8, members: &[u64], out: &mut Vec<u8>) {
    match tag {
        RUNS => {
            // Alternating run lengths starting at 1 with a present run (empty when 1 is absent); trailing absence is
            // implied.
            if members.first().is_some_and(|m| *m != 1) {
                varint(out, &0);
            }
            let mut next = 1;
            for chunk in members.chunk_by(|a, b| a + 1 == *b) {
                let (start, end) = (chunk[0], chunk[chunk.len() - 1]);
                if start != next {
                    varint(out, &(start - next));
                }
                varint(out, &(end - start + 1));
                next = end + 1;
            }
        }
        DELTAS => {
            let mut last = 0;
            for &m in members {
                varint(out, &(m - last));
                last = m;
            }
        }
        _ => {
            let top = members.last().copied().unwrap_or(0) as usize;
            let mut bits = vec![0u8; top.div_ceil(8)];
            for &m in members {
                bits[(m - 1) as usize / 8] |= 1 << ((m - 1) % 8);
            }
            out.extend(bits);
        }
    }
}

/// The members of an encoded set, none above `limit`; None when malformed or out of range.
pub fn decode(data: &[u8], limit: u64) -> Option<Vec<u64>> {
    let r = &mut Reader::new(data);
    let tag = r.u8()?;
    let mut out = Vec::new();
    match tag {
        RUNS => {
            let (mut next, mut present) = (1u64, true);
            for _ in 0..=2 * limit {
                if !r.more() {
                    return Some(out);
                }
                let length = r.varint()?;
                let end = next.checked_add(length).filter(|end| *end <= limit + 1)?;
                if present {
                    out.extend(next..end);
                }
                (next, present) = (end, !present);
            }
            None
        }
        DELTAS => {
            let mut last = 0u64;
            for _ in 0..limit {
                if !r.more() {
                    return Some(out);
                }
                last = last.checked_add(r.varint()?).filter(|m| *m > last && *m <= limit)?;
                out.push(last);
            }
            (!r.more()).then_some(out)
        }
        BITMAP => {
            let bits = r.take(data.len() - 1)?;
            for (i, byte) in bits.iter().enumerate() {
                for bit in 0..8 {
                    if byte >> bit & 1 == 1 {
                        out.push((i * 8 + bit + 1) as u64);
                    }
                }
            }
            out.last().is_none_or(|m| *m <= limit).then_some(out)
        }
        _ => None,
    }
}

#[cfg(test)]
#[path = "set.test.rs"]
mod tests;
