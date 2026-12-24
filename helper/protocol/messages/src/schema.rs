//! The definitions as data (helper/protocol/codegen `schema` writes one table per definition set: `messages::SCHEMA`,
//! `messages::api::SCHEMA`): each type's shape, a message's or struct's fields' forms in their order, a command's and
//! a notification's payload forms. Walks over it read any version's bytes without per-type code: `same`, the one
//! comparison of a recorded value with an actual one (the replay check's), and the capture recorder's walks
//! (helper/captures). Scalars and container boundaries are `wire`'s.

use crate::wire::{self, Cursor, Value};

/// A scalar's encoding: length-prefixed bytes (strings, bytes, ranges), a varint (its native width in the form), a
/// fixed width (f64, bool; any field of a struct), a dynamic value, a native frame (its type, then its sized bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Atom { Bytes, Varint, Fixed(u8), Value, Frame }

#[derive(Clone, Copy, Debug)]
pub enum Form { Atom(Atom, u8), Named(usize), Optional(&'static Form), List(&'static Form) }

/// A field: its form, and the definitions' marks (`secret`: never recorded; `clock`: compared by its presence).
pub struct Field { pub name: &'static str, pub scalar: &'static str, pub form: Form, pub secret: bool, pub clock: bool }

pub enum Shape { Message(&'static [Field]), Struct(&'static [Field]), Enum(u8, &'static [u16]), Flags(u64), Union(&'static [(u16, Option<Form>)]) }

pub struct Schema {
    pub names: &'static [&'static str],
    pub titles: &'static [&'static str],
    /// Definitions' existing enum/union tags and flag masks with their names, in types order.
    pub labels: &'static [&'static [(u64, &'static str, &'static str)]],
    pub types: &'static [Shape],
    /// (part, id, params, result) per command; (part, id, data) per notification.
    pub commands: &'static [(u16, u16, Form, Option<Form>)],
    pub notifies: &'static [(u16, u16, Form)],
}

impl Atom {
    pub fn take(self, c: &mut Cursor<'_>) -> Option<()> {
        match self {
            Self::Bytes => { c.bytes()?; }
            Self::Varint => { c.varint()?; }
            Self::Fixed(n) => { c.take(n.into())?; }
            Self::Value => { Value::walk(c, 0, false)?; }
            Self::Frame => { c.byte().filter(|k| *k != 0)?; c.bytes()?; }
        }
        Some(())
    }
}

/// One original field or list element, followed by its children and then `Leave`. All byte slices borrow
/// the original encoding; `body` distinguishes a nested message body from its length-prefixed element.
pub enum Visit<'a> {
    Enter { name: &'static str, scalar: &'static str, form: Form, bytes: &'a [u8], body: bool, fixed: bool },
    Leave,
}

impl Schema {
    /// Walk one current typed payload without copying or rewriting its bytes. Unknown suffixes fail closed.
    pub fn visit<'a>(&self, form: Form, bytes: &'a [u8], visit: &mut impl FnMut(Visit<'a>)) -> Option<()> {
        self.visiting("", "", form, bytes, true, false, 0, visit)
    }

    fn visiting<'a>(&self, name: &'static str, scalar: &'static str, form: Form, bytes: &'a [u8], body: bool, fixed: bool,
                   depth: u32, visit: &mut impl FnMut(Visit<'a>)) -> Option<()> {
        (depth <= wire::DEPTH * 2).then_some(())?;
        visit(Visit::Enter { name, scalar, form, bytes, body, fixed });
        let mut c = Cursor::new(bytes);
        match form {
            Form::Named(n) => match self.types.get(n)? {
                shape @ (Shape::Message(fields) | Shape::Struct(fields)) => {
                    let data = if body { bytes } else { c.bytes()? };
                    if !body && c.more() { return None }
                    let mut fields_at = Cursor::new(data);
                    for field in *fields {
                        if !fields_at.more() { break }
                        let fixed = matches!(shape, Shape::Struct(_));
                        let encoded = self.skip(field.form, &mut fields_at, fixed, depth + 1)?;
                        self.visiting(field.name, field.scalar, field.form, encoded, false, fixed, depth + 1, visit)?;
                    }
                    if fields_at.more() { return None }
                }
                Shape::Union(variants) => {
                    let tag = u16::try_from(c.varint()?).ok()?;
                    let data = c.bytes()?;
                    if c.more() { return None }
                    match variants.iter().find(|v| v.0 == tag)?.1 {
                        Some(inner) => self.visiting("", self.labels.get(n)?.iter().find(|v|v.0==u64::from(tag))?.2, inner, data, true, false, depth + 1, visit)?,
                        None if data.is_empty() => {},
                        None => return None,
                    }
                }
                Shape::Enum(_, _) | Shape::Flags(_) => {
                    self.skip(form, &mut c, fixed, depth)?;
                    if c.more() { return None }
                }
            },
            Form::Optional(inner) => {
                match c.byte()? {
                    0 => {},
                    1 => {
                        let encoded = self.skip(*inner, &mut c, false, depth + 1)?;
                        self.visiting("", scalar, *inner, encoded, false, false, depth + 1, visit)?;
                    }
                    _ => return None,
                }
                if c.more() { return None }
            }
            Form::List(inner) => {
                let count = c.count()?;
                let width = if matches!(inner, Form::Named(n) if matches!(self.types.get(*n)?, Shape::Struct(_))) {
                    Some(usize::try_from(c.varint()?).ok()?)
                } else { None };
                for _ in 0..count {
                    let encoded = match width {
                        Some(width) => c.take(width)?,
                        None => self.skip(*inner, &mut c, false, depth + 1)?,
                    };
                    self.visiting("", scalar, *inner, encoded, width.is_some(), false, depth + 1, visit)?;
                }
                if c.more() { return None }
            }
            Form::Atom(_, _) => {
                self.skip(form, &mut c, fixed, depth)?;
                if c.more() { return None }
            }
        }
        visit(Visit::Leave);
        Some(())
    }

    /// A type by its definitions name.
    pub fn form(&self, name: &str) -> Option<Form> { self.names.iter().position(|n| *n == name).map(Form::Named) }
    pub fn command(&self, id: (u16, u16)) -> Option<&(u16, u16, Form, Option<Form>)> { self.commands.iter().find(|e| (e.0, e.1) == id) }
    pub fn notify(&self, id: (u16, u16)) -> Option<Form> { self.notifies.iter().find(|e| (e.0, e.1) == id).map(|e| e.2) }

    /// Whether `actual` (a value of `form`, written by this program) holds what `recorded` holds, on the fields the
    /// recording has: `within`, then both as `canonical` writes them (this version's decode and encode: a field the
    /// recording lacks reads as its default on both sides). A field appended since the recording is not the
    /// recording's to compare (spec: append-only versions, "old version readable by new code"), so an old capture
    /// stays the oracle of a newer program. False when either does not read.
    pub fn same(&self, form: Form, recorded: &[u8], actual: &[u8], canonical: impl Fn(&[u8]) -> Option<Vec<u8>>) -> bool {
        self.within(Some(form), recorded, actual).and_then(|a| canonical(&a)).is_some_and(|a| canonical(recorded) == Some(a))
    }

    /// `actual`, a value of `form`, with only the fields `recorded` (the same value as the recording's definitions
    /// wrote it) has; everything else is `actual`'s. None when the two do not read.
    pub fn within(&self, form: Option<Form>, recorded: &[u8], actual: &[u8]) -> Option<Vec<u8>> {
        let Some(form) = form else { return Some(actual.to_vec()) };
        let mut out = Vec::new();
        self.lockstep(form, &mut Cursor::new(recorded), &mut Cursor::new(actual), &mut out, 0)?;
        Some(out)
    }

    /// `within`'s walk: the recorded value (`r`) and the actual one (`a`) field by field; what `a` has past `r`'s
    /// fields is left out.
    fn lockstep(&self, form: Form, r: &mut Cursor<'_>, a: &mut Cursor<'_>, out: &mut Vec<u8>, depth: u32) -> Option<()> {
        (depth <= wire::DEPTH * 2).then_some(())?;
        let Form::Named(n) = form else { return self.pair(form, r, a, false, out, depth) };
        match self.types.get(n)? {
            shape @ (Shape::Message(fields) | Shape::Struct(fields)) => for field in *fields {
                if !r.more() || !a.more() { break }
                self.pair(field.form, r, a, matches!(shape, Shape::Struct(_)), out, depth)?;
            },
            Shape::Union(variants) => {
                let (tag, data) = (r.varint()?, r.bytes()?);
                let theirs = a.varint()?;
                wire::varint(out, theirs);
                let form = variants.iter().find(|v| u64::from(v.0) == theirs).and_then(|v| v.1).filter(|_| tag == theirs);
                wire::bytes(out, &self.within(form, data, a.bytes()?)?);
            }
            _ => { self.skip(form, r, false, depth)?; out.extend(self.skip(form, a, false, depth)?); }
        }
        Some(())
    }

    fn pair(&self, form: Form, r: &mut Cursor<'_>, a: &mut Cursor<'_>, fixed: bool, out: &mut Vec<u8>, depth: u32) -> Option<()> {
        match form {
            Form::Named(n) if matches!(self.types.get(n)?, Shape::Message(_) | Shape::Struct(_)) =>
                wire::bytes(out, &self.within(Some(form), r.bytes()?, a.bytes()?)?),
            Form::Named(n) if !(fixed && matches!(self.types.get(n)?, Shape::Enum(..))) => self.lockstep(form, r, a, out, depth + 1)?,
            Form::Optional(inner) => {
                let (theirs, ours) = (a.byte()?, r.byte()?);
                out.push(theirs);
                match (ours, theirs) {
                    (1, 1) => self.pair(*inner, r, a, false, out, depth + 1)?,
                    (_, 1) => out.extend(self.skip(*inner, a, false, depth)?),
                    (1, _) => { self.skip(*inner, r, false, depth)?; }
                    _ => {}
                }
            }
            Form::List(inner) => {
                let (ours, theirs) = (r.count()?, a.count()?);
                wire::varint(out, theirs as u64);
                if let Form::Named(n) = inner && matches!(self.types.get(*n)?, Shape::Struct(_)) {
                    // Fixed rows: a field appended widens each row; the recording's width is its fields.
                    let (width, stride) = (usize::try_from(r.varint()?).ok()?, usize::try_from(a.varint()?).ok()?);
                    r.take(width.checked_mul(ours)?)?;
                    wire::varint(out, width.min(stride) as u64);
                    for _ in 0..theirs { out.extend(&a.take(stride)?[..width.min(stride)]); }
                } else {
                    for index in 0..ours.max(theirs) {
                        match (index < ours, index < theirs) {
                            (true, true) => self.pair(*inner, r, a, false, out, depth + 1)?,
                            (false, true) => out.extend(self.skip(*inner, a, false, depth)?),
                            _ => { self.skip(*inner, r, false, depth)?; }
                        }
                    }
                }
            }
            // Atoms and fixed enums: the actual's, the recorded one passed.
            _ => { self.skip(form, r, fixed, depth)?; out.extend(self.skip(form, a, fixed, depth)?); }
        }
        Some(())
    }

    /// The bytes of one element of `form` at `c` (passed); `fixed`: a struct's field.
    pub fn skip<'a>(&self, form: Form, c: &mut Cursor<'a>, fixed: bool, depth: u32) -> Option<&'a [u8]> {
        let mut start = *c;
        self.pass(form, c, fixed, depth)?;
        start.take(start.left() - c.left())
    }

    fn pass(&self, form: Form, c: &mut Cursor<'_>, fixed: bool, depth: u32) -> Option<()> {
        (depth <= wire::DEPTH * 2).then_some(())?;
        match form {
            Form::Atom(_, width) if fixed => Atom::Fixed(width).take(c),
            Form::Atom(atom, _) => atom.take(c),
            Form::Named(n) => match self.types.get(n)? {
                Shape::Enum(width, _) => if fixed { Atom::Fixed(*width).take(c) } else if *width == 1 { Atom::Fixed(1).take(c) } else { Atom::Varint.take(c) },
                Shape::Flags(_) => Atom::Varint.take(c),
                Shape::Message(_) | Shape::Struct(_) => Atom::Bytes.take(c),
                Shape::Union(_) => { c.varint()?; c.bytes().map(drop) }
            },
            Form::Optional(inner) => match c.byte()? {
                0 => Some(()),
                1 => self.pass(*inner, c, false, depth + 1),
                _ => None,
            },
            Form::List(inner) => {
                let count = c.count()?;
                if let Form::Named(n) = inner && matches!(self.types.get(*n)?, Shape::Struct(_)) {
                    let size = usize::try_from(c.varint()?).ok()?;
                    return c.take(count.checked_mul(size)?).map(drop);
                }
                (0..count).try_for_each(|_| self.pass(*inner, c, false, depth + 1))
            }
        }
    }
}

#[cfg(test)]
mod reflection_tests {
    use super::*;
    use crate::{api::Envelope,wire::Put};

    fn put(value: &impl Put) -> Vec<u8> { let mut bytes=Vec::new();value.put(&mut bytes);bytes }

    #[test]
    fn constructed_envelopes_expose_each_field_and_round_trip() {
        let mut fixture=Vec::new();
        for e in crate::api_tests::envelopes() { wire::sized(&mut fixture, |out| e.write(out)); }
        let mut frames=Cursor::new(&fixture);
        let mut written=Vec::new();
        let schema=&crate::api::SCHEMA;
        for _ in 0.. {
            if !frames.more() { break }
            let bytes=frames.bytes().unwrap();
            let envelope=Envelope::decode(bytes).unwrap();
            let expected=match &envelope {
                Envelope::Call(v)=>vec![("route",put(&v.route)),("call",put(&v.call)),("part",put(&v.part)),("command",put(&v.command)),("params",put(&v.params))],
                Envelope::Cancel(v)=>vec![("route",put(&v.route)),("call",put(&v.call))],
                Envelope::Result(v)=>vec![("route",put(&v.route)),("call",put(&v.call)),("outcome",put(&v.outcome))],
                Envelope::Notify(v)=>vec![("route",put(&v.route)),("part",put(&v.part)),("notify",put(&v.notify)),("data",put(&v.data))],
                Envelope::Unknown(..)=>panic!("frozen fixture contains an unknown envelope"),
            };
            let (mut depth,mut found)=(0usize,Vec::new());
            schema.visit(schema.form("envelope").unwrap(),bytes,&mut |event|match event {
                Visit::Enter { name,bytes:field,.. }=>{
                    let at=(field.as_ptr() as usize).checked_sub(bytes.as_ptr() as usize).unwrap();
                    assert_eq!(bytes.get(at..at+field.len()),Some(field));
                    if depth==2 { found.push((name,field.to_vec())); }
                    depth+=1;
                }
                Visit::Leave=>depth-=1,
            }).unwrap();
            assert_eq!((depth,found),(0,expected));
            wire::sized(&mut written,|out|envelope.write(out));
        }
        assert_eq!(written,fixture);
    }
}
