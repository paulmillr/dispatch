//! Ghostty's Unicode properties and grapheme break rules, as data (tables.py writes unicode.bin from the Swift port's
//! pinned extract of Ghostty's tables): no other Unicode source, so widths and clusters match the reference terminal.

const DATA: &[u8] = include_bytes!("unicode.bin");
const STAGE1: usize = 2;
const STAGE2: usize = STAGE1 + 0x1100;
const VALUES: usize = STAGE2 + DATA[0] as usize * 256;
const BREAKS: usize = VALUES + DATA[1] as usize * 2;
/// Grapheme break classes (uucode's GraphemeBreakNoControl).
const CLASSES: usize = 18;
pub const EXTENDED_PICTOGRAPHIC: u8 = 11;

/// REGIONAL INDICATOR SYMBOL LETTER A to Z: two make a flag.
pub const REGIONAL: std::ops::RangeInclusive<u32> = 0x1F1E6..=0x1F1FF;

/// Cells a code point takes on its own: Latin-1 one, others from the table; `wcwidth`: as a C library's wcwidth gives
/// it (a stock mosh server's, helper/protocol/ssp/spec.md 8.6.2): the same, but a regional indicator takes one.
pub fn width(point: u32, wcwidth: bool) -> usize {
    if point <= 0xFF || wcwidth && REGIONAL.contains(&point) { 1 } else { props(point).width() }
}

/// A code point's properties (Ghostty's packed `Properties`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Props(u16);

impl Props {
    /// Cells it takes on its own: 0, 1 or 2.
    pub fn width(self) -> usize {
        usize::from(self.0 & 3)
    }

    /// Joining a grapheme, it leaves the cluster's width as it is.
    pub fn zero_in_grapheme(self) -> bool {
        self.0 & 4 != 0
    }

    pub fn class(self) -> u8 {
        (self.0 >> 3 & 31) as u8
    }

    /// A base of an emoji variation sequence (VS15/VS16 change its width).
    pub fn vs_base(self) -> bool {
        self.0 & 0x100 != 0
    }
}

pub fn props(point: u32) -> Props {
    let point = point.min(0x10FFFF) as usize;
    let block = usize::from(DATA[STAGE1 + (point >> 8)]);
    let value = VALUES + 2 * usize::from(DATA[STAGE2 + block * 256 + (point & 255)]);
    Props(u16::from_le_bytes([DATA[value], DATA[value + 1]]))
}

/// Whether a cluster breaks between `a` and `b`; `state` carries the sequence state (regional indicators, emoji ZWJ,
/// Indic conjuncts) from one pair to the next, starting at 0.
pub fn breaks(a: u32, b: u32, state: &mut u8) -> bool {
    let entry = DATA[BREAKS + (usize::from(*state) * CLASSES + usize::from(props(a).class())) * CLASSES + usize::from(props(b).class())];
    *state = entry >> 1;
    entry & 1 != 0
}

#[cfg(test)]
#[path = "unicode.test.rs"]
mod tests;
