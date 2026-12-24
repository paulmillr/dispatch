//! The upstream queue-file formats 1/2 (upstream core/wire/body.rs PLAIN).
//! This is private persistence compatibility, not another app/helper protocol. Native I/O
//! observations still use generated SystemValue; the record and its operations run on replay.
use super::Error;
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Data<'a> {
    Null,
    Bool(bool),
    Unsigned(u64),
    Signed(i64),
    Float(f64),
    String(&'a str),
    Bytes(&'a [u8]),
    Array(Vec<Data<'a>>),
    Object(Vec<(&'a str, Data<'a>)>),
}
impl<'a> Data<'a> {
    pub fn get(&self, key: &str) -> Option<&Self> {
        if let Self::Object(fields) = self {
            fields.iter().find_map(|(k, v)| (*k == key).then_some(v))
        } else {
            None
        }
    }
    pub fn string(&self) -> Option<&str> {
        if let Self::String(v) = self {
            Some(v)
        } else {
            None
        }
    }
    pub fn unsigned(&self) -> Option<u64> {
        if let Self::Unsigned(v) = self {
            Some(*v)
        } else {
            None
        }
    }
    pub fn boolean(&self) -> Option<bool> {
        if let Self::Bool(v) = self {
            Some(*v)
        } else {
            None
        }
    }
    pub fn array(&self) -> Option<std::slice::Iter<'_, Self>> {
        if let Self::Array(v) = self {
            Some(v.iter())
        } else {
            None
        }
    }
}
fn corrupt() -> Error {
    Error {
        code: "protocol",
        message: "Invalid binary message body".into(),
    }
}
pub(super) fn encode_plain(value: &Data<'_>) -> Result<Vec<u8>, Error> {
    fn size(bytes: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        out.extend(
            u32::try_from(bytes.len())
                .map_err(|_| corrupt())?
                .to_le_bytes(),
        );
        out.extend(bytes);
        Ok(())
    }
    fn put(value: &Data<'_>, out: &mut Vec<u8>, depth: usize) -> Result<(), Error> {
        if depth >= 512 {
            return Err(corrupt());
        }
        match value {
            Data::Null => out.push(0),
            Data::Bool(v) => out.push(if *v { 2 } else { 1 }),
            Data::Unsigned(v) => {
                out.push(3);
                out.extend(v.to_le_bytes());
            }
            Data::Signed(v) if *v >= 0 => {
                out.push(3);
                out.extend((*v as u64).to_le_bytes());
            }
            Data::Signed(v) => {
                out.push(4);
                out.extend(v.to_le_bytes());
            }
            Data::Float(v) => {
                if !v.is_finite() {
                    return Err(corrupt());
                }
                out.push(5);
                out.extend(v.to_le_bytes());
            }
            Data::String(v) => {
                out.push(6);
                size(v.as_bytes(), out)?;
            }
            Data::Bytes(v) => {
                out.push(11);
                size(v, out)?;
            }
            Data::Array(values) => {
                out.push(7);
                out.extend(
                    u32::try_from(values.len())
                        .map_err(|_| corrupt())?
                        .to_le_bytes(),
                );
                for value in values {
                    put(value, out, depth + 1)?;
                }
            }
            Data::Object(values) => {
                out.push(8);
                out.extend(
                    u32::try_from(values.len())
                        .map_err(|_| corrupt())?
                        .to_le_bytes(),
                );
                for (key, value) in values {
                    out.extend(u16::MAX.to_le_bytes());
                    size(key.as_bytes(), out)?;
                    put(value, out, depth + 1)?;
                }
            }
        }
        Ok(())
    }
    let mut bytes = Vec::new();
    put(value, &mut bytes, 0)?;
    Ok(bytes)
}
pub(super) fn decode_plain(bytes: &[u8]) -> Result<Data<'_>, Error> {
    struct Reader<'a> {
        bytes: &'a [u8],
    }
    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
            let (value, rest) = self.bytes.split_at_checked(n).ok_or_else(corrupt)?;
            self.bytes = rest;
            Ok(value)
        }
        fn len(&mut self) -> Result<usize, Error> {
            Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()) as usize)
        }
        fn bytes(&mut self) -> Result<&'a [u8], Error> {
            let n = self.len()?;
            self.take(n)
        }
        fn string(&mut self) -> Result<&'a str, Error> {
            std::str::from_utf8(self.bytes()?).map_err(|_| corrupt())
        }
        fn read(&mut self, depth: usize) -> Result<Data<'a>, Error> {
            if depth >= 512 {
                return Err(corrupt());
            }
            Ok(match self.take(1)?[0] {
                0 => Data::Null,
                1 => Data::Bool(false),
                2 => Data::Bool(true),
                3 => Data::Unsigned(u64::from_le_bytes(self.take(8)?.try_into().unwrap())),
                4 => {
                    let v = i64::from_le_bytes(self.take(8)?.try_into().unwrap());
                    if v >= 0 {
                        Data::Unsigned(v as u64)
                    } else {
                        Data::Signed(v)
                    }
                }
                5 => {
                    let v = f64::from_le_bytes(self.take(8)?.try_into().unwrap());
                    if !v.is_finite() {
                        return Err(corrupt());
                    }
                    Data::Float(v)
                }
                6 => Data::String(self.string()?),
                11 => Data::Bytes(self.bytes()?),
                7 => {
                    let n = self.len()?;
                    if n > self.bytes.len() {
                        return Err(corrupt());
                    }
                    let mut values = Vec::new();
                    for _ in 0..n {
                        values.push(self.read(depth + 1)?)
                    }
                    Data::Array(values)
                }
                8 => {
                    let n = self.len()?;
                    if n > self.bytes.len() / 7 {
                        return Err(corrupt());
                    }
                    let mut values = Vec::new();
                    for _ in 0..n {
                        if self.take(2)? != u16::MAX.to_le_bytes() {
                            return Err(corrupt());
                        }
                        let key = self.string()?;
                        values.push((key, self.read(depth + 1)?));
                    }
                    Data::Object(values)
                }
                _ => return Err(corrupt()),
            })
        }
    }
    let mut reader = Reader { bytes };
    let value = reader.read(0)?;
    if !reader.bytes.is_empty() {
        return Err(corrupt());
    }
    Ok(value)
}
