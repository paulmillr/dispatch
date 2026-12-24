//! The recorder's and the inspector's walks over the definitions as data (`messages::schema`, the same table the
//! replay check compares by). Wire scalars and container boundaries use messages::wire.
use super::{Plan, Step};
use messages::schema::{Atom, Form, Schema, Shape};
use messages::wire::{self, Cursor};

include!(concat!(env!("OUT_DIR"),"/mask.rs"));

/// The payload a frame's envelope carries, by its form: walked at the envelope's first bytes leaf (a call's params, a
/// result's ok data, a notification's data: the only bytes leaf of each, and appending keeps it first).
type Injection = Option<Option<Form>>;

#[cfg(test)]
#[path = "schema.test.rs"]
mod tests;

pub(crate) const UNKNOWN: &str = "unknown, reader older than capture";
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Unknown { ty: &'static str, kind: &'static str, number: Option<u64>, bytes: Vec<u8> }
impl std::fmt::Display for Unknown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f,"[{UNKNOWN}: {} {}",self.ty,self.kind)?;
        if let Some(number) = self.number { write!(f,"={number}")?; }
        write!(f," {:?}]",self.bytes)
    }
}

// Every mode walks exactly the same fields. Only inspection may retain bounded unknown data; recording refuses
// unknown fields that might contain secrets. Inspection never applies the walk's normalization plan. Recording marks
// secret fields; comparing marks clock fields instead.
struct Walk<'a> { schema: &'a Schema, unknown: Option<Vec<Unknown>>, clocks: bool, payload: Injection }

/// The walks a capture makes over a definition set.
pub(crate) trait Walks {
    fn root(&self, form: Option<Form>, bytes: &[u8], secret: bool, payload: Injection, depth: u32) -> Option<Plan>;
    fn audit(&self, form: Option<Form>, bytes: &[u8]) -> Option<Vec<Unknown>>;
    fn unclocked(&self, form: Option<Form>, bytes: Vec<u8>) -> Vec<u8>;
}

impl Walks for Schema {
    fn root(&self, form: Option<Form>, bytes: &[u8], secret: bool, payload: Injection, depth: u32) -> Option<Plan> {
        Walk { schema:self,unknown:None,clocks:false,payload }.root(form,bytes,secret,depth)
    }

    fn audit(&self, form: Option<Form>, bytes: &[u8]) -> Option<Vec<Unknown>> {
        let mut walk = Walk { schema:self,unknown:Some(Vec::new()),clocks:false,payload:None };
        walk.root(form,bytes,false,0)?;
        walk.unknown
    }

    /// `bytes`, a value of `form`, with each clock field's value written as zero and its presence kept: what captures
    /// compare (spec: time is relative to protocol start, never state). As they are when the walk does not read them.
    fn unclocked(&self, form: Option<Form>, bytes: Vec<u8>) -> Vec<u8> {
        Walk { schema:self,unknown:None,clocks:true,payload:None }.root(form,&bytes,false,0).and_then(|plan|plan.apply(&bytes)).unwrap_or(bytes)
    }
}

impl Walk<'_> {
    fn note(&mut self, ty: &'static str, kind: &'static str, number: Option<u64>, bytes: &[u8]) {
        self.unknown.as_mut().expect("inspection mode").push(Unknown { ty,kind,number,bytes:bytes.to_vec() });
    }

    fn root(&mut self, form: Option<Form>, bytes: &[u8], secret: bool, depth: u32) -> Option<Plan> {
        (depth <= wire::DEPTH * 2).then_some(())?;
        let mut c = Cursor::new(bytes);
        let mut plan = Plan::default();
        if let Some(form) = form { self.body(form,&mut c,secret,depth,&mut plan)?; }
        // Unknown tails may be new secret fields. An old recorder must refuse them instead of writing plaintext.
        if c.more() {
            self.unknown.as_ref()?;
            let ty = match form { Some(Form::Named(n)) => *self.schema.names.get(n)?, _ => "value" };
            let bytes = c.rest();self.note(ty,"fields",None,bytes);plan.copy(bytes.len());
        }
        Some(plan)
    }

    fn atom(&mut self, atom: Atom, c: &mut Cursor<'_>, secret: bool, depth: u32, plan: &mut Plan) -> Option<()> {
        let before = c.left();
        if atom == Atom::Bytes {
            let data = c.bytes()?;
            if let Some(form) = self.payload.take() {
                plan.0.push(Step::Sized(self.root(form,data,secret,depth+1)?));
                return Some(());
            }
        } else { atom.take(c)?; }
        // A secret marker stands for a scalar (its kind kept); a dynamic tree or a frame is not one.
        if secret && matches!(atom, Atom::Value | Atom::Frame) { return None }
        if secret { plan.0.push(Step::Secret(atom)); } else { plan.copy(before-c.left()); }
        Some(())
    }

    fn number(&mut self, n: usize, atom: Atom, c: &mut Cursor<'_>, secret: bool, depth: u32, plan: &mut Plan) -> Option<()> {
        if self.unknown.is_some() {
            let mut peek = *c;
            let value = match atom {
                Atom::Varint => peek.varint()?,
                Atom::Fixed(width) => peek.take(width.into())?.iter().rev().fold(0,|v,b|(v << 8) | u64::from(*b)),
                Atom::Bytes | Atom::Value | Atom::Frame => unreachable!("enum/flag numbers"),
            };
            let unknown = match self.schema.types.get(n)? {
                Shape::Enum(_,ids) => (!ids.iter().any(|id|u64::from(*id) == value)).then_some(("enum",value)),
                Shape::Flags(mask) => (value & !*mask != 0).then_some(("flags",value & !*mask)),
                _ => unreachable!("enum/flag shapes"),
            };
            if let Some((kind,value)) = unknown {
                let mut raw = *c;
                self.note(self.schema.names[n],kind,Some(value),raw.take(c.left()-peek.left())?);
            }
        }
        self.atom(atom,c,secret,depth,plan)
    }

    fn body(&mut self, form: Form, c: &mut Cursor<'_>, secret: bool, depth: u32, plan: &mut Plan) -> Option<()> {
        let Form::Named(n) = form else { return self.element(form,c,secret,false,depth,plan) };
        let schema = self.schema;
        match schema.types.get(n)? {
            shape @ (Shape::Message(fields)|Shape::Struct(fields)) => {
                for field in *fields {
                    if !c.more() { break }
                    self.element(field.form,c,secret || if self.clocks { field.clock } else { field.secret },matches!(shape,Shape::Struct(_)),depth,plan)?;
                }
            }
            Shape::Enum(width,_) => self.number(n,if *width == 1 { Atom::Fixed(1) } else { Atom::Varint },c,secret,depth,plan)?,
            Shape::Flags(_) => self.number(n,Atom::Varint,c,secret,depth,plan)?,
            Shape::Union(variants) => {
                let before = c.left();
                let tag = u16::try_from(c.varint()?).ok()?;
                plan.copy(before-c.left());
                let data = c.bytes()?;
                let form = variants.iter().find(|v|v.0 == tag).map(|v|v.1);
                // An empty unknown variant has no value to expose. A nonempty one needs its definitions.
                let child = if form.is_none() && self.unknown.is_some() {
                    self.note(schema.names[n],"variant",Some(tag.into()),data);
                    let mut child = Plan::default();child.copy(data.len());child
                } else { self.root(form.flatten(),data,secret,depth+1)? };
                plan.0.push(Step::Sized(child));
            }
        }
        Some(())
    }

    fn element(&mut self, form: Form, c: &mut Cursor<'_>, secret: bool, fixed: bool, depth: u32, plan: &mut Plan) -> Option<()> {
        let schema = self.schema;
        match form {
            Form::Atom(atom,width) => self.atom(if fixed { Atom::Fixed(width) } else { atom },c,secret,depth,plan)?,
            Form::Named(n) => match schema.types.get(n)? {
                Shape::Enum(width,_) if fixed => self.number(n,Atom::Fixed(*width),c,secret,depth,plan)?,
                Shape::Message(_)|Shape::Struct(_) => {
                    let data = c.bytes()?;
                    plan.0.push(Step::Sized(self.root(Some(form),data,secret,depth+1)?));
                }
                _ => self.body(form,c,secret,depth,plan)?,
            },
            Form::Optional(inner) => {
                let present = c.byte()?;
                (present <= 1).then_some(())?;
                plan.copy(1);
                if present == 1 { self.element(*inner,c,secret,false,depth,plan)?; }
            }
            Form::List(inner) => {
                let before = c.left();
                let count = c.count()?;
                let stride = match inner {
                    Form::Named(n) if matches!(schema.types.get(*n)?,Shape::Struct(_)) => Some(usize::try_from(c.varint()?).ok()?),
                    _ => None,
                };
                plan.copy(before-c.left());
                for _ in 0..count {
                    if let Some(stride) = stride {
                        let child = self.root(Some(*inner),c.take(stride)?,secret,depth+1)?;
                        plan.0.extend(child.0);
                    } else { self.element(*inner,c,secret,false,depth,plan)?; }
                }
            }
        }
        Some(())
    }

}
