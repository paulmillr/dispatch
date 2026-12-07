//! Base64 (RFC 4648's standard alphabet) as Ghostty reads it in each place: strict text (no whitespace, `=` only as the
//! padding of the last group), padding required or optional, trailing bits checked (Zig's std decoder) or not (simdutf's,
//! Ghostty's simd decodeStrict); and a stream of such text cut anywhere (its simd Streaming decoder). Kitty graphics
//! payloads, which skip whitespace, have their own reader (kitty.rs).

/// The alphabet, and each byte's value in it (0xFF: not in it).
pub(crate) const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
pub(crate) const VALUES: [u8; 256] = {
    let (mut table, mut at) = ([0xFFu8; 256], 0);
    while at < 64 {
        table[ALPHABET[at] as usize] = at as u8;
        at += 1;
    }
    table
};

/// Bytes as padded base64.
pub fn encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let group = chunk.iter().enumerate().fold(0u32, |group, (at, byte)| group | u32::from(*byte) << (16 - 8 * at));
        for at in 0..4 {
            out.push(if at <= chunk.len() { char::from(ALPHABET[(group >> (18 - 6 * at) & 63) as usize]) } else { '=' });
        }
    }
    out
}

/// Strict base64 decoded: `padded` requires whole groups (else padding is optional: none, or whole groups with it);
/// `canonical` refuses set bits past the last byte.
pub(crate) fn decode(text: &[u8], padded: bool, canonical: bool) -> Option<Vec<u8>> {
    let body = text.strip_suffix(b"==").or_else(|| text.strip_suffix(b"=")).unwrap_or(text);
    let rest = text.len() % 4;
    if padded && rest != 0 || body.len() < text.len() && rest != 0 || rest == 1 {
        return None;
    }
    let (mut out, mut bits, mut count) = (Vec::with_capacity(body.len() / 4 * 3 + 2), 0u32, 0);
    for byte in body {
        let value = VALUES[usize::from(*byte)];
        if value == 0xFF {
            return None;
        }
        (bits, count) = (bits << 6 | u32::from(value), count + 6);
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    (body.len() % 4 != 1 && !(canonical && bits & ((1 << count) - 1) != 0)).then_some(out)
}

/// A strict base64 stream cut anywhere (Ghostty's Streaming decoder): groups decode as they complete; a padded group
/// ends the text so far (what follows starts anew); `finish` wants no part of a group left.
#[derive(Clone, Default)]
pub(crate) struct Stream {
    carry: Vec<u8>,
}

impl Stream {
    /// The next piece: its whole groups' bytes, None when it is not base64.
    pub fn feed(&mut self, text: &[u8]) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        let mut rest = text;
        // A part of a group left before: filled first (`=` only from its third character on).
        if !self.carry.is_empty() {
            let take = (4 - self.carry.len()).min(rest.len());
            for (at, byte) in rest[..take].iter().enumerate() {
                if VALUES[usize::from(*byte)] == 0xFF && !(*byte == b'=' && self.carry.len() + at >= 2) {
                    return None;
                }
            }
            self.carry.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if self.carry.len() < 4 {
                return Some(out);
            }
            let group = std::mem::take(&mut self.carry);
            out.extend(decode(&group, true, false)?);
            if group[3] == b'=' {
                return rest.is_empty().then_some(out);
            }
        }
        let whole = rest.len() - rest.len() % 4;
        out.extend(decode(&rest[..whole], true, false)?);
        if whole > 0 && rest[whole - 1] == b'=' {
            return (whole == rest.len()).then_some(out);
        }
        for (at, byte) in rest[whole..].iter().enumerate() {
            if VALUES[usize::from(*byte)] == 0xFF && !(*byte == b'=' && at >= 2) {
                return None;
            }
        }
        self.carry = rest[whole..].to_vec();
        Some(out)
    }

    /// The stream ends: whole groups only (true), and it starts anew.
    pub fn finish(&mut self) -> bool {
        std::mem::take(&mut self.carry).is_empty()
    }
}
