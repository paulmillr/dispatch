//! The protobuf binary wire format, as much as mosh's messages need: varint and length-delimited fields written in
//! canonical form (shortest varints), and a reader that yields fields in order and passes the 32- and 64-bit fixed
//! kinds as `Other` so callers skip unknown fields. Groups (deprecated, never used by mosh) are malformed.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    /// A fixed32 or fixed64 field: nothing mosh uses, skipped by callers like any unknown field.
    Other,
}

/// Fields of one message, in wire order. After an error it yields nothing more.
pub struct Fields<'a>(pub &'a [u8]);

impl<'a> Iterator for Fields<'a> {
    type Item = Result<(u32, Value<'a>), Malformed>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let field = self.field();
        if field.is_err() {
            self.0 = &[];
        }
        Some(field)
    }
}

impl<'a> Fields<'a> {
    fn field(&mut self) -> Result<(u32, Value<'a>), Malformed> {
        let key = self.varint()?;
        let number = u32::try_from(key >> 3).ok().filter(|n| (1..1 << 29).contains(n)).ok_or(Malformed)?;
        let value = match key & 7 {
            0 => Value::Varint(self.varint()?),
            2 => {
                let len = usize::try_from(self.varint()?).map_err(|_| Malformed)?;
                Value::Bytes(self.take(len)?)
            }
            1 => self.take(8).map(|_| Value::Other)?,
            5 => self.take(4).map(|_| Value::Other)?,
            _ => return Err(Malformed),
        };
        Ok((number, value))
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], Malformed> {
        let (head, rest) = self.0.split_at_checked(n).ok_or(Malformed)?;
        self.0 = rest;
        Ok(head)
    }

    /// At most 10 bytes; the tenth may only carry the 64th bit.
    fn varint(&mut self) -> Result<u64, Malformed> {
        let mut v = 0u64;
        for (i, &b) in self.0.iter().enumerate().take(10) {
            if i == 9 && b > 1 {
                return Err(Malformed);
            }
            v |= u64::from(b & 0x7f) << (7 * i);
            if b < 0x80 {
                self.0 = &self.0[i + 1..];
                return Ok(v);
            }
        }
        Err(Malformed)
    }
}

/// An int32 field holding a value 1 to 4096 (terminal sizes); anything else is malformed.
pub fn size(value: Value) -> Result<u16, Malformed> {
    match value {
        Value::Varint(v) => u16::try_from(v).ok().filter(|v| (1..=4096).contains(v)).ok_or(Malformed),
        _ => Err(Malformed),
    }
}

pub fn varint(out: &mut Vec<u8>, mut v: u64) {
    for _ in 0..9 {
        if v < 0x80 {
            break;
        }
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// Bytes of `v` as a varint.
pub fn varint_len(v: u64) -> usize {
    (64 - (v | 1).leading_zeros() as usize).div_ceil(7)
}

/// A varint field.
pub fn uint(out: &mut Vec<u8>, field: u32, v: u64) {
    varint(out, u64::from(field) << 3);
    varint(out, v);
}

/// The key and length of a length-delimited field; its `len` bytes follow.
pub fn header(out: &mut Vec<u8>, field: u32, len: usize) {
    varint(out, u64::from(field) << 3 | 2);
    varint(out, len as u64);
}

/// A length-delimited field.
pub fn bytes(out: &mut Vec<u8>, field: u32, data: &[u8]) {
    header(out, field, data.len());
    out.extend_from_slice(data);
}

/// Bytes a length-delimited field with a body of `len` bytes takes.
pub fn bytes_len(field: u32, len: usize) -> usize {
    varint_len(u64::from(field) << 3) + varint_len(len as u64) + len
}

#[cfg(test)]
#[path = "proto.test.rs"]
mod tests;
