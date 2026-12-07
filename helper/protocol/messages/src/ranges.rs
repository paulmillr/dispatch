//! `ranges` (integration.md 1.11): a set of positions within a universe [0, N), as runs [(start, length)] sorted,
//! apart and not empty. Its bytes, to the end of its field: `lead segment (gap segment)*`, every number a varint;
//! `lead` the first segment's first position << 1 | the polarity (1: the segments list what is not in the set); `gap`
//! the next segment's first position minus the previous segment's last, minus one. A segment: a run `L` (L >= 1), a
//! mask `0 B bits` (B >= 1 bytes, the last not zero; bit i is the position at +1+i), a list `0 0 K d1..dK` (K >= 1
//! more positions, each d the distance from the one before, minus one). An empty field is the empty set.

use crate::wire::{self, Cursor};

pub type Runs = Vec<(u64, u64)>;

/// Where a message holds it: its length, then its segments (None: they do not read as a set within `universe`).
pub fn take(c: &mut Cursor<'_>, universe: u64) -> Option<Runs> {
    read(c.bytes()?, universe)
}

/// Writes `runs` (within [0, universe)) where a message holds them: their length, then the smaller of the set's
/// representable encoding and its complement's.
pub fn write(out: &mut Vec<u8>, runs: &[(u64, u64)], universe: u64) {
    wire::sized(out, |out| encode(runs, universe, out));
}

/// Bytes of a varint.
fn cost(v: u64) -> usize {
    let mut out = Vec::new();
    wire::varint(&mut out, v);
    out.len()
}

fn complement(runs: &[(u64, u64)], n: u64) -> Runs {
    let (mut out, mut at) = (Vec::with_capacity(runs.len() + 1), 0);
    for (s, l) in runs {
        if *s > at {
            out.push((at, s - at));
        }
        at = s + l;
    }
    if at < n {
        out.push((at, n - at));
    }
    out
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Run,
    Mask,
    List,
}

/// The zero varints before a segment of each kind (the most frequent takes none).
fn zeros(k: Kind) -> usize {
    match k {
        Kind::Run => 0,
        Kind::Mask => 1,
        Kind::List => 2,
    }
}

/// What leads segment `i`: the first position with the polarity, or the gap.
fn lead(rs: &[(u64, u64)], i: usize, polarity: u64) -> u64 {
    if i == 0 { rs[0].0 << 1 | polarity } else { rs[i].0 - rs[i - 1].0 - rs[i - 1].1 }
}

/// The bytes of a mask over runs [i, j).
fn mask_bytes(rs: &[(u64, u64)], i: usize, j: usize) -> u64 {
    (rs[j - 1].0 + rs[j - 1].1 - 1 - rs[i].0).div_ceil(8)
}

/// The bytes of a segment over runs [i, j) (its lead apart).
fn segment(rs: &[(u64, u64)], i: usize, j: usize, k: Kind) -> usize {
    zeros(k)
        + match k {
            Kind::Run => cost(rs[i].1),
            Kind::Mask => {
                let b = mask_bytes(rs, i, j);
                cost(b) + b as usize
            }
            Kind::List => {
                let members: u64 = rs[i..j].iter().map(|r| r.1).sum();
                cost(members - 1) + (i + 1..j).map(|k| cost(rs[k].0 - rs[k - 1].0 - rs[k - 1].1)).sum::<usize>() + (members - (j - i) as u64) as usize
            }
        }
}

/// The segments, in one pass: at each run, a mask and a list each grown over the next runs while they can still pay
/// (their saving against the runs alone no more than 8 bytes below the best seen) and ended where they saved most;
/// the one saving more per position wins, else the run stands alone. A run of 16 or more ends both.
fn greedy(rs: &[(u64, u64)], polarity: u64) -> Vec<(usize, usize, Kind)> {
    let (n, mut segs, mut i) = (rs.len(), Vec::new(), 0);
    let run = |k: usize| cost(lead(rs, k, polarity)) + segment(rs, k, k + 1, Kind::Run);
    for _ in 0..n {
        if i >= n {
            break;
        }
        let grow = |k: Kind| {
            let (mut runs, mut members, mut best): (usize, u64, Option<(i64, usize, u64)>) = (run(i), rs[i].1, None);
            let mut j = i + 1;
            for _ in i + 1..n {
                if !(rs[i].1 < 16 && rs[j].1 < 16) {
                    break;
                }
                runs += run(j);
                members += rs[j].1;
                j += 1;
                let saving = runs as i64 - (cost(lead(rs, i, polarity)) + segment(rs, i, j, k)) as i64;
                if best.is_some_and(|b| saving < b.0 - 8) || (best.is_none() && saving < -8) {
                    break;
                }
                if saving > 0 && best.is_none_or(|b| saving > b.0) {
                    best = Some((saving, j, members));
                }
            }
            best
        };
        let pick = match (grow(Kind::Mask), grow(Kind::List)) {
            (Some(m), Some(l)) if m.0 * l.2 as i64 >= l.0 * m.2 as i64 => (m.1, Kind::Mask),
            (Some(_), Some(l)) | (None, Some(l)) => (l.1, Kind::List),
            (Some(m), None) => (m.1, Kind::Mask),
            (None, None) => (i + 1, Kind::Run),
        };
        segs.push((i, pick.0, pick.1));
        i = pick.0;
    }
    segs
}

fn segments(rs: &[(u64, u64)], polarity: u64, out: &mut Vec<u8>) {
    for (i, j, k) in greedy(rs, polarity) {
        wire::varint(out, lead(rs, i, polarity));
        out.extend(std::iter::repeat_n(0, zeros(k)));
        match k {
            Kind::Run => wire::varint(out, rs[i].1),
            Kind::Mask => {
                let (first, b) = (rs[i].0, mask_bytes(rs, i, j) as usize);
                wire::varint(out, b as u64);
                let at = out.len();
                out.resize(at + b, 0);
                for p in rs[i..j].iter().flat_map(|(s, l)| *s..s + l).filter(|p| *p > first) {
                    let x = (p - first - 1) as usize;
                    out[at + x / 8] |= 1 << (x % 8);
                }
            }
            Kind::List => {
                wire::varint(out, rs[i..j].iter().map(|r| r.1).sum::<u64>() - 1);
                for k in i..j {
                    if k > i {
                        wire::varint(out, rs[k].0 - rs[k - 1].0 - rs[k - 1].1);
                    }
                    out.extend(std::iter::repeat_n(0, rs[k].1 as usize - 1));
                }
            }
        }
    }
}

/// The representable set or complement within [0, n), whichever is smaller (the set when they tie); the full set
/// never as an empty complement (an empty field is the empty set).
fn encode(runs: &[(u64, u64)], n: u64, out: &mut Vec<u8>) {
    let fits = |runs: &[(u64, u64)]| runs.first().is_none_or(|r| r.0 <= u64::MAX >> 1);
    let present = fits(runs);
    let mut set = Vec::new();
    if present { segments(runs, 0, &mut set); }
    let absent = complement(runs, n);
    assert!(present || (!absent.is_empty() && fits(&absent)), "a set or its complement starts within the folded lead");
    if !absent.is_empty() && fits(&absent) {
        let mut other = Vec::new();
        segments(&absent, 1, &mut other);
        if !present || other.len() < set.len() {
            set = other;
        }
    }
    out.extend(set);
}

/// The set the bytes say; None for three zeros, a mask ending in a zero byte, a position at or past `n`, or a
/// position past 2^64.
pub fn read(data: &[u8], n: u64) -> Option<Runs> {
    let (mut c, mut set, mut polarity, mut last) = (Cursor::new(data), Runs::new(), 0, None::<u64>);
    let add = |set: &mut Runs, s: u64, l: u64| {
        let end = s.checked_add(l - 1)?;
        (end < n).then_some(())?;
        match set.last_mut() {
            Some(r) if r.0 + r.1 == s => r.1 += l,
            _ => set.push((s, l)),
        }
        Some(end)
    };
    for _ in 0..data.len() {
        if !c.more() {
            break;
        }
        let g = c.varint()?;
        let first = match last {
            None => {
                polarity = g & 1;
                g >> 1
            }
            Some(p) => p.checked_add(1)?.checked_add(g)?,
        };
        let (mut zeros, mut v) = (0, c.varint()?);
        for _ in 0..2 {
            if v != 0 {
                break;
            }
            zeros += 1;
            v = c.varint()?;
        }
        (v != 0).then_some(())?;
        let end = match zeros {
            0 => add(&mut set, first, v)?,
            1 => {
                let bytes = c.take(usize::try_from(v).ok()?)?;
                (*bytes.last()? != 0).then_some(())?;
                add(&mut set, first, 1)?;
                let mut end = first;
                for (i, byte) in bytes.iter().enumerate() {
                    let mut x = *byte;
                    for _ in 0..8 {
                        if x == 0 {
                            break;
                        }
                        end = first.checked_add(1 + i as u64 * 8 + u64::from(x.trailing_zeros()))?;
                        add(&mut set, end, 1)?;
                        x &= x - 1;
                    }
                }
                end
            }
            _ => {
                let mut p = first;
                add(&mut set, p, 1)?;
                for _ in 0..v {
                    p = p.checked_add(1)?.checked_add(c.varint()?)?;
                    add(&mut set, p, 1)?;
                }
                p
            }
        };
        last = Some(end);
    }
    Some(if polarity == 1 { complement(&set, n) } else { set })
}

#[cfg(test)]
#[path = "ranges.test.rs"]
mod tests;
