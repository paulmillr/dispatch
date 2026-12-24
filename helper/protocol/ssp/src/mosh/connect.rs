//! Bootstrap text (spec 2.4, 2.5): the session key's text form and the connect line a server prints.

use std::fmt;

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// The 16-byte session key. Text form: standard base64 (RFC 4648 section 4) without the two `=`, so 22 characters;
/// the last carries the key's 2 lowest bits and 4 zero bits.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Key(pub [u8; 16]);

impl Key {
    /// The text form; None unless exactly 22 alphabet characters whose padding bits are zero (so it re-encodes the
    /// same, as the stock client requires).
    pub fn parse(text: &str) -> Option<Self> {
        let digits: Vec<u128> = text.bytes().map(|c| ALPHABET.iter().position(|&a| a == c).map(|d| d as u128)).collect::<Option<_>>()?;
        let [head @ .., last] = &digits[..] else { return None };
        if digits.len() != 22 || *last & 15 != 0 {
            return None;
        }
        Some(Self((head.iter().fold(0, |k, d| k << 6 | d) << 2 | last >> 4).to_be_bytes()))
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let k = u128::from_be_bytes(self.0);
        let digit = |i: u32| ALPHABET[if i < 21 { (k >> (122 - 6 * i)) & 63 } else { (k & 3) << 4 } as usize] as char;
        (0..22).try_for_each(|i| write!(f, "{}", digit(i)))
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "Key({self})")
    }
}

/// `MOSH CONNECT <port> <key>`: where the server listens and the session key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Connect {
    pub port: u16,
    pub key: Key,
}

/// A line that starts like a connect line but is not a valid one (the stock wrapper treats it as an error).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed;

impl Connect {
    /// One line of the server's output (without its line feed): None if it is not a connect line, else the stock
    /// wrapper's rule: one space, decimal digits (a port 1 to 65535), one space, a 22-character key, optional trailing
    /// white space (a CR included).
    pub fn parse(line: &str) -> Option<Result<Self, Malformed>> {
        let rest = line.strip_prefix("MOSH CONNECT ")?;
        let (port, key) = rest.trim_end().split_once(' ').unwrap_or((rest, ""));
        let port = port.bytes().all(|b| b.is_ascii_digit()).then(|| port.parse::<u16>().ok()).flatten().filter(|&p| p != 0);
        Some(port.zip(Key::parse(key)).map(|(port, key)| Self { port, key }).ok_or(Malformed))
    }
}

/// The line as the server prints it, line feed included.
impl fmt::Display for Connect {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        writeln!(f, "MOSH CONNECT {} {}", self.port, self.key)
    }
}

#[cfg(test)]
#[path = "connect.test.rs"]
mod tests;
