//! The checked Herdr native observer protocols. Bincode 2 standard integers inside u32LE-sized frames.
//! Only Hello and ObserveTerminal are written: this connection cannot acquire ownership or resize a pane.
use crate::Error;

pub(super) const LIMIT: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Protocol(pub(super) u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message<'a> {
    Welcome {
        version: u32,
        ansi: bool,
        error: Option<&'a str>,
    },
    Frame {
        seq: u64,
        cols: u16,
        rows: u16,
        full: bool,
        bytes: &'a [u8],
    },
    Other,
}

impl Protocol {
    /// An unrecognized version must use the public API instead.
    pub fn new(version: u32) -> Option<Self> {
        [19, 22].contains(&version).then_some(Self(version))
    }
    /// Minimal direct-terminal observer handshake; no pixel graphics or local keybindings.
    pub fn hello(self, cols: u16, rows: u16, out: &mut Vec<u8>) {
        frame(out, |out| {
            for value in [0, self.0.into(), cols.into(), rows.into()] {
                uint(value, out);
            }
            out.extend_from_slice(if self.0 == 19 {
                &[0, 0, 1, 0, 1]
            } else {
                &[0, 0, 0]
            });
        });
    }
    pub fn observe(self, target: &str, out: &mut Vec<u8>) {
        frame(out, |out| {
            uint(if self.0 == 19 { 8 } else { 7 }, out);
            uint(target.len() as u64, out);
            out.extend_from_slice(target.as_bytes());
        });
    }
    /// One complete frame and its consumed length. Incomplete data stays with the caller.
    pub fn read(self, bytes: &[u8]) -> Result<Option<(Message<'_>, usize)>, Error> {
        let Some(total) = size(bytes)? else {
            return Ok(None);
        };
        let Some(payload) = bytes.get(4..total) else {
            return Ok(None);
        };
        let parse = || -> Option<Message<'_>> {
            let mut cursor = Cursor(payload);
            let tag = u32::try_from(cursor.uint::<4>()?).ok()?;
            let message = if tag == 0 {
                let version = u32::try_from(cursor.uint::<4>()?).ok()?;
                let encoding = cursor.uint::<4>()?;
                if encoding > 1 {
                    return None;
                }
                let error = if cursor.boolean()? {
                    let size = usize::try_from(cursor.uint::<8>()?).ok()?;
                    Some(std::str::from_utf8(cursor.take(size)?).ok()?)
                } else {
                    None
                };
                Message::Welcome {
                    version,
                    ansi: encoding == 1,
                    error,
                }
            } else if tag == if self.0 == 19 { 2 } else { 1 } {
                let seq = cursor.uint::<8>()?;
                let cols = u16::try_from(cursor.uint::<2>()?).ok()?;
                let rows = u16::try_from(cursor.uint::<2>()?).ok()?;
                let full = cursor.boolean()?;
                let size = usize::try_from(cursor.uint::<8>()?).ok()?;
                let bytes = cursor.take(size)?;
                Message::Frame {
                    seq,
                    cols,
                    rows,
                    full,
                    bytes,
                }
            } else {
                return Some(Message::Other);
            };
            cursor.0.is_empty().then_some(message)
        };
        Ok(Some((parse().ok_or(Error::Malformed)?, total)))
    }
}

/// Validated total length, available as soon as the four-byte prefix has arrived.
pub(super) fn size(bytes: &[u8]) -> Result<Option<usize>, Error> {
    let Some(prefix) = bytes.get(..4) else {
        return Ok(None);
    };
    let size = u32::from_le_bytes(prefix.try_into().unwrap()) as usize;
    if size == 0 || size > LIMIT {
        return Err(Error::Malformed);
    }
    Ok(Some(size + 4))
}

fn frame(out: &mut Vec<u8>, write: impl FnOnce(&mut Vec<u8>)) {
    let at = out.len();
    out.extend_from_slice(&[0; 4]);
    write(out);
    let size = out.len() - at - 4;
    assert!(
        size <= LIMIT,
        "native Herdr observer message exceeds frame limit"
    );
    out[at..at + 4].copy_from_slice(&(size as u32).to_le_bytes());
}

fn uint(value: u64, out: &mut Vec<u8>) {
    if value < 251 {
        out.push(value as u8);
        return;
    }
    let (marker, size) = if value <= u16::MAX.into() {
        (251, 2)
    } else if value <= u32::MAX.into() {
        (252, 4)
    } else {
        (253, 8)
    };
    out.push(marker);
    out.extend_from_slice(&value.to_le_bytes()[..size]);
}

struct Cursor<'a>(&'a [u8]);
impl<'a> Cursor<'a> {
    fn take(&mut self, size: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(size)?;
        self.0 = tail;
        Some(head)
    }
    fn uint<const N: usize>(&mut self) -> Option<u64> {
        match self.take(1)?[0] {
            value @ 0..=250 => Some(value.into()),
            marker @ 251..=253 => {
                let mut bytes = [0; 8];
                let size = 1 << (marker - 250);
                if size > N {
                    return None;
                }
                bytes[..size].copy_from_slice(self.take(size)?);
                Some(u64::from_le_bytes(bytes))
            }
            _ => None,
        }
    }
    fn boolean(&mut self) -> Option<bool> {
        match self.take(1)?[0] {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}
