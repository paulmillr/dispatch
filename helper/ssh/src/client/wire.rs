//! SSH's byte framing (RFC 4251, 5) and base64 (RFC 4648, 4), as key blobs, `authorized_keys` lines and key files
//! use them. Reading refuses what a canonical writer never writes: every reader here is given bytes from a file or a
//! server, and what it accepts is written back unchanged (key records, fingerprints).

/// A cursor over SSH wire data. A read past the end of the data fails (None); its caller reads no further.
pub(crate) struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(head)
    }
    pub fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }
    /// `string`: a length and that many bytes.
    pub fn string(&mut self) -> Option<&'a [u8]> {
        let count = self.u32()?;
        self.take(usize::try_from(count).ok()?)
    }
    /// A `string` of UTF-8.
    pub fn text(&mut self) -> Option<&'a str> {
        std::str::from_utf8(self.string()?).ok()
    }
    /// `mpint`, as written: the shortest two's complement form (no zero byte before a byte below 0x80, zero as no
    /// bytes).
    pub fn mpint(&mut self) -> Option<&'a [u8]> {
        let bytes = self.string()?;
        match bytes {
            [0] | [0, 0..=0x7f, ..] => None,
            _ => Some(bytes),
        }
    }
    /// A positive `mpint` without its sign byte.
    pub fn positive(&mut self) -> Option<&'a [u8]> {
        match self.mpint()? {
            [] | [0x80..=0xff, ..] => None,
            [0, rest @ ..] => Some(rest),
            bytes => Some(bytes),
        }
    }
    pub fn done(&self) -> bool { self.0.is_empty() }
}

/// Appends a `string`.
pub(crate) fn string(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Base64, padded as key lines and files have it, or not (fingerprints).
pub(crate) fn base64(bytes: &[u8], padded: bool) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let word = chunk.iter().fold(0u32, |word, byte| word << 8 | u32::from(*byte)) << (8 * (3 - chunk.len()));
        for index in 0..4 {
            if index <= chunk.len() { out.push(ALPHABET[(word >> (18 - 6 * index) & 63) as usize] as char) } else if padded { out.push('=') }
        }
    }
    out
}

/// A byte buffer wiped on drop so early error returns never leave decoded secret material behind.
pub(crate) struct Wipe(pub Vec<u8>);

impl Drop for Wipe {
    fn drop(&mut self) { crate::transport::zero(&mut self.0); }
}

/// The bytes of padded base64, only as `base64` writes them: whole groups of four letters, `=` only to fill the last
/// group, and no bits set in the last letter beyond the bytes it carries. Any partially decoded output is wiped on error.
pub(crate) fn unbase64(text: &[u8]) -> Option<Vec<u8>> {
    if text.len() % 4 != 0 { return None; }
    let mut out = Wipe(Vec::with_capacity(text.len() / 4 * 3));
    let groups = text.len() / 4;
    for (index, group) in text.chunks_exact(4).enumerate() {
        let padding = group.iter().rev().take_while(|letter| **letter == b'=').count();
        if padding > 2 || (padding > 0 && index + 1 != groups) { return None; }
        let mut word = 0u32;
        for letter in &group[..4 - padding] {
            let value = match letter {
                b'A'..=b'Z' => letter - b'A',
                b'a'..=b'z' => letter - b'a' + 26,
                b'0'..=b'9' => letter - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => return None,
            };
            word = word << 6 | u32::from(value);
        }
        word <<= 6 * padding;
        if padding > 0 && word & ((1 << (8 * padding)) - 1) != 0 { return None; }
        out.0.extend_from_slice(&word.to_be_bytes()[1..4 - padding]);
    }
    Some(std::mem::take(&mut out.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips_and_refuses_what_it_never_writes() {
        // RFC 4648, 10.
        for (bytes, text) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(bytes.as_bytes(), true), text);
            assert_eq!(base64(bytes.as_bytes(), false), text.trim_end_matches('='));
            assert_eq!(unbase64(text.as_bytes()).as_deref(), Some(bytes.as_bytes()));
        }
        for refused in ["Zg", "Zg=", "Zg===", "Z===", "Zh==", "Zm9=", "Zm8=Zm8=", "Zm 9v", "Zm9v\n", "Zm-_", "=Zm9"] {
            assert_eq!(unbase64(refused.as_bytes()), None, "{refused}");
        }
        let every: Vec<u8> = (0..=255).collect();
        for count in 0..every.len() { assert_eq!(unbase64(base64(&every[..count], true).as_bytes()).as_deref(), Some(&every[..count])); }
    }

    #[test]
    fn an_mpint_is_read_only_in_its_shortest_form() {
        let read = |bytes: &[u8]| { let mut data = Vec::new(); string(&mut data, bytes); (Reader(&data).mpint().map(<[u8]>::to_vec), Reader(&data).positive().map(<[u8]>::to_vec)) };
        assert_eq!(read(&[]), (Some(vec![]), None));
        assert_eq!(read(&[1, 0, 1]), (Some(vec![1, 0, 1]), Some(vec![1, 0, 1])));
        assert_eq!(read(&[0, 0x80, 1]), (Some(vec![0, 0x80, 1]), Some(vec![0x80, 1])));
        assert_eq!(read(&[0x80, 1]), (Some(vec![0x80, 1]), None));
        assert_eq!(read(&[0]), (None, None));
        assert_eq!(read(&[0, 0x7f]), (None, None));
        assert_eq!(read(&[0, 0, 0x80]), (None, None));
        let mut reader = Reader(&[0, 0, 0, 5, 1, 2]);
        assert_eq!((reader.string(), reader.0.len()), (None, 2));
    }
}
