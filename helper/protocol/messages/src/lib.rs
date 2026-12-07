//! Dispatch's protocol messages: the parts' definitions (`api/<N>.json`) generated into `api` (declarations, their
//! behaviour helper/protocol/derive's over the runtime `wire`), and the old single-file definitions (`versions/1.json`, the
//! crate root) while landed code reads them. README.md: the wire and the API.

extern crate self as messages;

pub mod context;
/// Shared CPU-selected SHA-256 and portable comparison path.
#[allow(unsafe_code)]
pub mod sha256 { include!(concat!(env!("OUT_DIR"), "/sha256.rs")); }
pub mod ranges;
pub mod schema;
pub mod wire;

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

/// The parts' definitions (`api/<N>.json`, one file per version): their types, `Command` and `Notify`, and the
/// envelope that carries them (helper/protocol/codegen `api`).
pub mod api {
    include!(concat!(env!("OUT_DIR"), "/api.rs"));
}

#[cfg(test)]
#[path = "lib.test.rs"]
mod tests;

#[cfg(test)]
#[path = "api.test.rs"]
mod api_tests;

#[cfg(test)]
#[path = "sha256.test.rs"]
mod sha256_tests;

/// Shared traversal and construction of the generated SystemValue tree.
pub mod value {
    use crate::api::{SystemKind as Kind, SystemNode as Node, SystemValue as Value};
    use std::io;

    fn atom(node: Node) -> Value { Value { nodes: vec![node] } }
    pub fn null() -> Value { atom(Node { kind: Kind::NULL, ..Default::default() }) }
    pub fn boolean(value: bool) -> Value { atom(Node { kind: Kind::BOOL, number: Some(u64::from(value)), ..Default::default() }) }
    pub fn unsigned(value: u64) -> Value { atom(Node { kind: Kind::UNSIGNED, number: Some(value), ..Default::default() }) }
    pub fn signed(value: i64) -> Value { atom(Node { kind: Kind::SIGNED, signed: Some(value), ..Default::default() }) }
    pub fn real(value: f64) -> Value { atom(Node { kind: Kind::REAL, real: Some(value), ..Default::default() }) }
    pub fn text(value: &str) -> Value { atom(Node { kind: Kind::STRING, text: Some(value.into()), ..Default::default() }) }
    pub fn bytes(value: &[u8]) -> Value { atom(Node { kind: Kind::BYTES, data: Some(value.into()), ..Default::default() }) }
    pub fn list(values: Vec<Value>) -> Value {
        let mut value = atom(Node { kind: Kind::LIST, number: Some(values.len() as u64), ..Default::default() });
        for child in values { value.nodes.extend(child.nodes); }
        value
    }
    pub fn map(mut fields: Vec<(&str, Value)>) -> Value {
        fields.sort_by(|a,b| a.0.cmp(b.0));
        let mut value = atom(Node { kind: Kind::MAP, number: Some(fields.len() as u64), ..Default::default() });
        for (key, child) in fields { value.nodes.extend(text(key).nodes); value.nodes.extend(child.nodes); }
        value
    }

    fn extent(nodes: &[Node]) -> Option<usize> {
        let mut pending = 1usize;
        for (at,node) in nodes.iter().enumerate() {
            pending = pending.checked_sub(1)?;
            let children = match node.kind {
                Kind::LIST => usize::try_from(node.number?).ok()?,
                Kind::MAP => usize::try_from(node.number?).ok()?.checked_mul(2)?,
                Kind::NULL => 0,
                Kind::BOOL if node.number? <= 1 => 0,
                Kind::UNSIGNED if node.number.is_some() => 0,
                Kind::SIGNED if node.signed.is_some() => 0,
                Kind::REAL if node.real.is_some() => 0,
                Kind::STRING if node.text.is_some() => 0,
                Kind::BYTES if node.data.is_some() => 0,
                _ => return None,
            };
            pending = pending.checked_add(children)?;
            if pending == 0 { return Some(at+1) }
        }
        None
    }

    pub fn read(bytes: &[u8]) -> io::Result<Value> {
        let value = Value::decode(bytes).ok_or(io::ErrorKind::InvalidData)?;
        if extent(&value.nodes) != Some(value.nodes.len()) { return Err(io::ErrorKind::InvalidData.into()) }
        Ok(value)
    }

    #[derive(Clone, Copy)]
    pub struct View<'a>(&'a [Node]);
    pub fn view(value: &Value) -> View<'_> { View(&value.nodes) }
    impl<'a> View<'a> {
        pub fn is_null(self) -> bool { self.0.first().is_some_and(|n| n.kind == Kind::NULL) }
        pub fn unsigned(self) -> Option<u64> { let n=self.0.first()?; (n.kind==Kind::UNSIGNED).then_some(n.number).flatten() }
        pub fn signed(self) -> Option<i64> { let n=self.0.first()?; (n.kind==Kind::SIGNED).then_some(n.signed).flatten() }
        pub fn real(self) -> Option<f64> { let n=self.0.first()?; (n.kind==Kind::REAL).then_some(n.real).flatten() }
        pub fn boolean(self) -> Option<bool> { let n=self.0.first()?; (n.kind==Kind::BOOL).then_some(n.number?==1) }
        pub fn string(self) -> Option<&'a str> { let n=self.0.first()?; (n.kind==Kind::STRING).then_some(n.text.as_deref()).flatten() }
        pub fn bytes(self) -> Option<&'a [u8]> { let n=self.0.first()?; (n.kind==Kind::BYTES).then_some(n.data.as_deref()).flatten() }
        pub fn array(self) -> Option<Values<'a>> {
            let n=self.0.first()?;
            (n.kind==Kind::LIST).then_some(Values { nodes:&self.0[1..], left:usize::try_from(n.number?).ok()? })
        }
        pub fn get(self, key: &str) -> Option<View<'a>> {
            self.fields()?.find_map(|(name,value)|(name==key).then_some(value))
        }
        pub fn fields(self) -> Option<Fields<'a>> {
            let n=self.0.first()?;
            if n.kind != Kind::MAP { return None }
            Some(Fields(Values { nodes:&self.0[1..], left:usize::try_from(n.number?).ok()?.checked_mul(2)? }))
        }
    }

    pub struct Fields<'a>(Values<'a>);
    impl<'a> Iterator for Fields<'a> {
        type Item=(&'a str,View<'a>);
        fn next(&mut self)->Option<Self::Item> {Some((self.0.next()?.string()?,self.0.next()?))}
    }

    pub struct Values<'a> { nodes: &'a [Node], left: usize }
    impl<'a> Iterator for Values<'a> {
        type Item=View<'a>;
        fn next(&mut self)->Option<Self::Item> {
            if self.left==0 { return None }
            let end=extent(self.nodes)?;
            let (value, rest)=self.nodes.split_at(end);
            self.nodes=rest;self.left-=1;
            Some(View(value))
        }
    }

}
