//! Diff items, the one encoding both of mosh's state types use (spec 7.1, 7.3): a diff is a protobuf message whose
//! field 1 repeats items; an item holds one of: field 2, bytes (keys or host output) in its field 4; field 3, a resize
//! with columns in field 5 and rows in field 6; field 7, an echo acknowledgment in its field 8.

use crate::proto::{self, Fields, Malformed, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// Key bytes (client to server) or host output (server to client).
    Bytes(Vec<u8>),
    Resize(u16, u16),
    Echo(u64),
}

/// The items of a diff, in order. An item with none of the three is skipped; one with several counts as the first of
/// bytes, resize, echo (what stock peers use). Enforce the emulator's side and cell limits before either role applies the diff.
pub fn decode(diff: &[u8]) -> Result<Vec<Item>, Malformed> {
    let mut items = Vec::new();
    for field in Fields(diff) {
        let item = match field? {
            (1, Value::Bytes(item)) => item,
            (1, _) => return Err(Malformed),
            _ => continue,
        };
        let (mut bytes, mut resize, mut echo) = (None, None, None);
        for field in Fields(item) {
            match field? {
                (2, Value::Bytes(b)) => bytes = Some(single(b, 4, |v| match v {
                    Value::Bytes(b) => Ok(b.to_vec()),
                    _ => Err(Malformed),
                })?.unwrap_or_default()),
                (3, Value::Bytes(b)) => {
                    let (mut cols, mut rows) = (Err(Malformed), Err(Malformed));
                    for f in Fields(b) {
                        match f? {
                            (5, v) => cols = proto::size(v),
                            (6, v) => rows = proto::size(v),
                            _ => {}
                        }
                    }
                    let (cols, rows) = (cols?, rows?);
                    if usize::from(cols) * usize::from(rows) > 262_144 { return Err(Malformed) }
                    resize = Some((cols, rows));
                }
                (7, Value::Bytes(b)) => echo = Some(single(b, 8, |v| match v {
                    Value::Varint(n) => Ok(n),
                    _ => Err(Malformed),
                })?.unwrap_or(0)),
                (2 | 3 | 7, _) => return Err(Malformed),
                _ => {}
            }
        }
        items.extend(bytes.map(Item::Bytes).or(resize.map(|(c, r)| Item::Resize(c, r))).or(echo.map(Item::Echo)));
    }
    Ok(items)
}

/// The last value of `field` in `message` (protobuf's rule for repeated scalars), converted.
fn single<T>(message: &[u8], field: u32, convert: impl Fn(Value) -> Result<T, Malformed>) -> Result<Option<T>, Malformed> {
    let mut out = None;
    for f in Fields(message) {
        let (n, v) = f?;
        if n == field {
            out = Some(convert(v)?);
        }
    }
    Ok(out)
}

/// Appends the encoding of `items` as stock peers write it (shortest varints, one item per field 1).
pub fn encode(items: &[Item], out: &mut Vec<u8>) {
    for item in items {
        let (field, inner) = match item {
            Item::Bytes(b) => (2, bytes_body(b.len())),
            Item::Resize(c, r) => (3, resize_body(*c, *r)),
            Item::Echo(n) => (7, 1 + proto::varint_len(*n)),
        };
        proto::header(out, 1, proto::bytes_len(field, inner));
        proto::header(out, field, inner);
        match item {
            Item::Bytes(b) => proto::bytes(out, 4, b),
            Item::Resize(c, r) => {
                proto::uint(out, 5, (*c).into());
                proto::uint(out, 6, (*r).into());
            }
            Item::Echo(n) => proto::uint(out, 8, *n),
        }
    }
}

fn bytes_body(n: usize) -> usize {
    proto::bytes_len(4, n)
}

fn resize_body(cols: u16, rows: u16) -> usize {
    2 + proto::varint_len(cols.into()) + proto::varint_len(rows.into())
}

/// Bytes `encode` writes for an item of `n` bytes.
pub fn bytes_len(n: usize) -> usize {
    proto::bytes_len(1, proto::bytes_len(2, bytes_body(n)))
}

/// Bytes `encode` writes for a resize item.
pub fn resize_len(cols: u16, rows: u16) -> usize {
    proto::bytes_len(1, proto::bytes_len(3, resize_body(cols, rows)))
}

#[cfg(test)]
#[path = "item.test.rs"]
mod tests;
