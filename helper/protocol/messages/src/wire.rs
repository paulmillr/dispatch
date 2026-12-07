//! What the generated code calls (helper/protocol/codegen's rust.rs, helper/protocol/derive): a bounded cursor, the scalar
//! encodings, each owned type's reader (`Element`) and writer (`Put`), the dynamic `Value`. The rules are integration.md
//! 6.2 and helper/protocol/messages/README.md "Wire"; reading never panics: anything malformed is None.

/// Nested messages, structs and unions deeper than this below a container are malformed.
pub const DEPTH: u32 = 32;
/// Lists and maps of a `value` deeper than this are malformed.
pub const VALUE_DEPTH: u32 = 64;
/// The most values (list items, a dynamic value's entries) one decode builds, over every cursor below its root. Bytes
/// bound them only at one per byte, each tens of bytes or more in memory. Upstream's (2dc162c9
/// Dispatch/Helper/HelperBinary.swift `nodes`): real replies stay far below it (the largest recorded, a long chat
/// session, about 14,000 values).
pub const VALUES: u32 = 1 << 20;
const RADIX: u32 = (DEPTH + 1).next_power_of_two();

#[derive(Clone, Copy, Debug)]
pub struct Cursor<'a> {
    data: &'a [u8],
    at: usize,
    depth: u32,
    /// Values this decode may still build (VALUES at its root), handed back by every cursor below it (`enter`).
    budget: u32,
}

impl<'a> Cursor<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0, depth: 0, budget: VALUES }
    }

    pub fn more(&self) -> bool {
        self.at < self.data.len()
    }

    pub fn left(&self) -> usize {
        self.data.len() - self.at
    }

    /// Everything not read yet.
    pub fn rest(&mut self) -> &'a [u8] {
        let out = &self.data[self.at..];
        self.at = self.data.len();
        out
    }

    pub fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let out = self.data.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(out)
    }

    pub fn byte(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    /// The protocol's varint (README "Wire"): a byte below 128 is the value; else the byte is 1, the count n of bytes
    /// that follow (3 bits: 1 to 8) and the value's top 4 bits, then the value's low 8n bits little endian. Only the
    /// shortest form reads (one encoding per value).
    pub fn varint(&mut self) -> Option<u64> {
        let first = *self.data.get(self.at)?;
        if first < 0x80 {
            self.at += 1;
            return Some(first.into());
        }
        let n = usize::from(first >> 4 & 7) + 1;
        let bytes = self.data.get(self.at + 1..self.at + 1 + n)?;
        let low = match self.data.get(self.at + 1..self.at + 9) {
            // fast-path: one unaligned load, masked to the n bytes
            Some(word) => u64::from_le_bytes(word.try_into().unwrap()) & (u64::MAX >> (64 - 8 * n)),
            None => bytes.iter().rev().fold(0, |v, b| v << 8 | u64::from(*b)),
        };
        let top = u64::from(first & 0x0f);
        let value = match n {
            8 if top != 0 => return None,
            8 => low,
            _ => top << (8 * n) | low,
        };
        // The largest value the form one byte shorter holds: a value at or below it is not the shortest form.
        let shorter = if n == 1 { 0x7f } else { (1u64 << (4 + 8 * (n - 1))) - 1 };
        (value > shorter).then_some(())?;
        self.at += 1 + n;
        Some(value)
    }

    /// An unsigned integer no larger than `max` (the field's type).
    pub fn unsigned(&mut self, max: u64) -> Option<u64> {
        self.varint().filter(|v| *v <= max)
    }

    /// A zigzagged signed integer within [min, max].
    pub fn signed(&mut self, min: i64, max: i64) -> Option<i64> {
        Some(unzigzag(self.varint()?)).filter(|v| (min..=max).contains(v))
    }

    pub fn float(&mut self) -> Option<f64> {
        self.fixed().map(f64::from_le_bytes)
    }

    pub fn boolean(&mut self) -> Option<bool> {
        match self.byte()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    /// A length or count: at most the bytes left (each item takes at least one).
    pub fn count(&mut self) -> Option<usize> {
        let n = self.varint()?;
        (n <= self.left() as u64).then_some(n as usize)
    }

    /// A count of values (a list's items, a dynamic value's entries), taken from the budget at once: one past what is
    /// left never reads (nor is anything reserved for it).
    pub fn items(&mut self) -> Option<usize> {
        let n = self.count()?;
        self.budget = self.budget.checked_sub(u32::try_from(n).ok()?)?;
        Some(n)
    }

    pub fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.count()?;
        self.take(n)
    }

    fn bounded(&mut self,max:u64)->Option<&'a[u8]> {
        let n=self.count()?;
        (n as u64<=max).then_some(())?;
        self.take(n)
    }

    fn option<T>(&mut self,read:impl FnOnce(&mut Self)->Option<T>)->Option<Option<T>> {
        match self.byte()? { 0=>Some(None),1=>read(self).map(Some),_=>None }
    }

    pub fn text(&mut self) -> Option<&'a str> {
        std::str::from_utf8(self.bytes()?).ok()
    }

    /// A fixed-width field of a struct: N bytes, malformed when fewer than N (but some) are left.
    pub fn fixed<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N).map(|b| b.try_into().unwrap())
    }

    /// A length, then `read` over exactly those bytes one level deeper; what it leaves (a newer writer's fields) is
    /// skipped.
    pub fn nested<T>(&mut self, read: impl FnOnce(&mut Cursor<'a>) -> Option<T>) -> Option<T> {
        let data = self.bytes()?;
        self.window(data, read)
    }

    /// `read` over `data`, one level deeper.
    pub(crate) fn window<T>(&mut self, data: &'a [u8], read: impl FnOnce(&mut Cursor<'a>) -> Option<T>) -> Option<T> {
        (self.depth % RADIX < DEPTH).then_some(())?;
        self.enter(Cursor { data, at: 0, depth: self.depth + 1, budget: self.budget }, read)
    }

    /// `read` over `child` (a cursor made from this one: `container`, `frame`); what it spends of the budget is spent.
    pub fn enter<'b, T>(&mut self, mut child: Cursor<'b>, read: impl FnOnce(&mut Cursor<'b>) -> Option<T>) -> Option<T> {
        let out = read(&mut child);
        self.budget = child.budget;
        out
    }

    /// A separate container in the same frame, with its full message budget.
    pub fn container(&self, data: &'a [u8]) -> Self {
        Self { data, at: 0, depth: self.depth / RADIX * RADIX, budget: self.budget }
    }

    /// Enter a native frame: root frames have their full budget even inside an outer message.
    pub fn frame(&self, data: &'a [u8]) -> Option<Self> {
        let level = self.depth / RADIX;
        (level <= DEPTH).then_some(Self { data, at: 0, depth: (level + 1) * RADIX, budget: self.budget })
    }
}

pub fn zigzag(value: i64) -> u64 {
    (value << 1 ^ value >> 63) as u64
}

pub fn unzigzag(value: u64) -> i64 {
    (value >> 1) as i64 ^ (value & 1).wrapping_neg() as i64
}

/// A type read where a message holds it (its nested form); `body` is its form inside a bytes container or a union
/// (no length of its own for messages, structs and unions).
pub trait Element<'a>: Sized {
    /// Bytes of each element in a list, for structs (a list of structs carries the element size once).
    const FIXED: Option<usize> = None;
    fn element(c: &mut Cursor<'a>) -> Option<Self>;
    fn body(c: &mut Cursor<'a>) -> Option<Self> {
        Self::element(c)
    }
}

/// A record's original encoded field; None when its writer stopped before this field.
pub struct Field<'a> {
    pub name: &'static str,
    pub bytes: Option<&'a [u8]>,
}

/// The generated record walk edits selected field encodings, retaining other spans and the unknown suffix.
pub struct Edit<'a> {
    cursor: Cursor<'a>,
    out: Vec<u8>,
    gap: bool,
}

impl<'a> Edit<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { cursor:Cursor::new(bytes),out:Vec::with_capacity(bytes.len()),gap:false }
    }

    pub fn field(&mut self, name: &'static str, read: impl FnOnce(&mut Cursor<'a>)->Option<()>, change: &mut impl FnMut(Field<'a>)->Option<Vec<u8>>) -> Option<()> {
        let start=self.cursor.at;
        let original=if self.cursor.more() {
            read(&mut self.cursor)?;
            Some(&self.cursor.data[start..self.cursor.at])
        } else { None };
        let replacement=change(Field { name,bytes:original });
        if let Some(bytes)=replacement.as_deref().or(original) {
            (!self.gap).then_some(())?;
            self.out.extend(bytes);
        } else { self.gap=true; }
        Some(())
    }

    pub fn finish(mut self) -> Vec<u8> {
        self.out.extend(self.cursor.rest());
        self.out
    }
}

/// A counted list of length-sized message bodies; replacements are complete encoded bodies.
pub fn map_list<'a>(data: &'a [u8], mut change: impl FnMut(usize,&'a [u8])->Option<Vec<u8>>) -> Option<Vec<u8>> {
    let mut cursor=Cursor::new(data);
    let count=cursor.items()?;
    let mut out=Vec::with_capacity(data.len());
    varint(&mut out,count as u64);
    for at in 0..count {
        let body=cursor.bytes()?;
        let replacement=change(at,body);
        bytes(&mut out,replacement.as_deref().unwrap_or(body));
    }
    (cursor.left()==0).then_some(out)
}

macro_rules! unsigned {
    ($($t:ty),*) => {$(
        impl<'a> Element<'a> for $t {
            fn element(c: &mut Cursor<'a>) -> Option<Self> {
                c.unsigned(<$t>::MAX.into()).map(|v| v as $t)
            }
        }
    )*};
}
unsigned!(u8, u16, u32, u64);

macro_rules! signed {
    ($($t:ty),*) => {$(
        impl<'a> Element<'a> for $t {
            fn element(c: &mut Cursor<'a>) -> Option<Self> {
                c.signed(<$t>::MIN.into(), <$t>::MAX.into()).map(|v| v as $t)
            }
        }
    )*};
}
signed!(i32, i64);

impl<'a> Element<'a> for f64 {
    fn element(c: &mut Cursor<'a>) -> Option<Self> {
        c.float()
    }
}

impl<'a> Element<'a> for bool {
    fn element(c: &mut Cursor<'a>) -> Option<Self> {
        c.boolean()
    }
}

impl<'a> Element<'a> for String {
    fn element(c: &mut Cursor<'a>) -> Option<Self> {
        c.text().map(str::to_owned)
    }
}

impl<'a> Element<'a> for Vec<u8> {
    fn element(c: &mut Cursor<'a>) -> Option<Self> {
        c.bytes().map(<[u8]>::to_vec)
    }
}

impl<'a, T: Element<'a>> Element<'a> for Option<T> {
    fn element(c: &mut Cursor<'a>) -> Option<Self> {
        c.option(T::element)
    }
}

/// A list: its count, then its elements (structs packed: the element size once, then the rows).
impl<'a, T: Element<'a> + Listed> Element<'a> for Vec<T> {
    fn element(c: &mut Cursor<'a>) -> Option<Self> {
        list_of(c, T::element)
    }
}

fn list_of<'a, T: Element<'a>>(c: &mut Cursor<'a>, mut read: impl FnMut(&mut Cursor<'a>) -> Option<T>) -> Option<Vec<T>> {
    let count = c.items()?;
    // Grown as read: a count is bounded by the bytes left, not by what its elements take in memory.
    let mut out = Vec::new();
    if T::FIXED.is_some() {
        // count * size <= left (a count of 0 holds no element, whatever its size)
        let size = usize::try_from(c.varint()?).ok()?;
        (size > 0 || count == 0).then_some(())?;
        let data = c.take(count.checked_mul(size)?)?;
        for at in 0..count { out.push(c.window(&data[at * size..(at + 1) * size], T::body)?); }
        return Some(out);
    }
    for _ in 0..count { out.push(read(c)?); }
    Some(out)
}

/// A declared maximum on each string/byte leaf, through optional/list composition.
pub trait Limited<'a>: Element<'a> {
    fn limited(c: &mut Cursor<'a>, max: u64) -> Option<Self>;
}

impl<'a> Limited<'a> for String {
    fn limited(c: &mut Cursor<'a>, max: u64) -> Option<Self> { std::str::from_utf8(c.bounded(max)?).ok().map(str::to_owned) }
}

impl<'a> Limited<'a> for Vec<u8> {
    fn limited(c: &mut Cursor<'a>, max: u64) -> Option<Self> { c.bounded(max).map(<[u8]>::to_vec) }
}

impl<'a, T: Limited<'a>> Limited<'a> for Option<T> {
    fn limited(c: &mut Cursor<'a>, max: u64) -> Option<Self> { c.option(|c| T::limited(c, max)) }
}

impl<'a, T: Limited<'a> + Listed> Limited<'a> for Vec<T> {
    fn limited(c: &mut Cursor<'a>, max: u64) -> Option<Self> { list_of(c, |c| T::limited(c, max)) }
}

/// A dynamic tree: the helper's genuinely open fields.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Value {
    #[default]
    Null,
    Bool(bool),
    Unsigned(u64),
    /// Below zero.
    Negative(i64),
    Float(f64),
    String(String),
    Bytes(Vec<u8>),
    List(Vec<Value>),
    Map(Vec<(String, Value)>),
}

impl Value {
    /// Reads a value's encoding (README "Wire": tag, then what it holds); `build`: builds it, else only checks it
    /// (a walk passing over it) and returns Null. One walk for both, so checking and building never disagree.
    pub(crate) fn walk(c: &mut Cursor, depth: u32, build: bool) -> Option<Value> {
        let inner = |c: &mut Cursor| (depth < VALUE_DEPTH).then(|| Value::walk(c, depth + 1, build)).flatten();
        let keep = |v: &dyn Fn() -> Value| if build { v() } else { Value::Null };
        Some(match c.byte()? {
            0 => Value::Null,
            1 => Value::Bool(false),
            2 => Value::Bool(true),
            3 => Value::Unsigned(c.varint()?),
            4 => Value::Negative(Some(unzigzag(c.varint()?)).filter(|v| *v < 0)?),
            5 => Value::Float(c.float()?),
            6 => {
                let t = c.text()?;
                keep(&|| Value::String(t.to_owned()))
            }
            7 => {
                let b = c.bytes()?;
                keep(&|| Value::Bytes(b.to_vec()))
            }
            8 => {
                let mut items = Vec::new();
                for _ in 0..c.items()? {
                    let v = inner(c)?;
                    if build {
                        items.push(v);
                    }
                }
                Value::List(items)
            }
            9 => {
                let mut pairs = Vec::new();
                for _ in 0..c.items()? {
                    let (k, v) = (c.text()?, inner(c)?);
                    if build {
                        pairs.push((k.to_owned(), v));
                    }
                }
                Value::Map(pairs)
            }
            _ => return None,
        })
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        match self {
            Value::Null => out.push(0),
            Value::Bool(b) => out.push(1 + u8::from(*b)),
            Value::Unsigned(n) => {
                out.push(3);
                varint(out, *n);
            }
            Value::Negative(n) => {
                out.push(4);
                varint(out, zigzag(*n));
            }
            Value::Float(f) => {
                out.push(5);
                out.extend(f.to_le_bytes());
            }
            Value::String(s) => {
                out.push(6);
                text(out, s);
            }
            Value::Bytes(b) => {
                out.push(7);
                bytes(out, b);
            }
            Value::List(items) => {
                out.push(8);
                varint(out, items.len() as u64);
                items.iter().for_each(|v| v.write(out));
            }
            Value::Map(pairs) => {
                out.push(9);
                varint(out, pairs.len() as u64);
                for (k, v) in pairs {
                    text(out, k);
                    v.write(out);
                }
            }
        }
    }
}

impl<'a> Element<'a> for Value {
    fn element(c: &mut Cursor<'a>) -> Option<Self> {
        Value::walk(c, 0, true)
    }
}

/// Frame type numbers of a class; frames of a class with a header carry it (a sized message) before their body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Class {
    pub name: &'static str,
    pub first: u8,
    pub last: u8,
    pub header: bool,
}

/// A frame as a body holds it: type, class (an index into `classes`), header bytes, body bytes.
pub type Raw4<'a> = (u8, usize, Option<&'a [u8]>, &'a [u8]);

/// One native frame; every caller uses the same framing grammar.
pub fn frame<'a>(c: &mut Cursor<'a>, classes: &[Class]) -> Option<Raw4<'a>> {
    let kind = c.byte().filter(|k| *k != 0)?;
    let bytes = c.bytes()?;
    let class = classes.iter().position(|cl| (cl.first..=cl.last).contains(&kind))?;
    let mut f = c.container(bytes);
    let header = if classes[class].header { Some(f.bytes()?) } else { None };
    Some((kind, class, header, f.rest()))
}

/// The frames of a body (type, size, header, body; back to back); None ends it: malformed past that point.
pub fn frames<'a>(body: &'a [u8], classes: &'a [Class]) -> impl Iterator<Item = Option<Raw4<'a>>> + 'a {
    let (mut c, mut broken) = (Cursor::new(body), false);
    std::iter::from_fn(move || {
        if broken || !c.more() {
            return None;
        }
        let next = frame(&mut c, classes);
        broken = next.is_none();
        Some(next)
    })
}

/// A method as the definitions describe it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MethodInfo {
    pub id: u16,
    pub name: &'static str,
    /// Its replies' priority class.
    pub class: &'static str,
    /// The param naming the pane it is about.
    pub subject: Option<&'static str>,
    /// Writes to a terminal: travels in the subject pane's input stream.
    pub writes: bool,
    pub subscription: bool,
    pub poll: bool,
    pub body: bool,
    /// Replaceable query state, keyed by method and all params within a viewer/route incarnation.
    pub state: bool,
    /// Effective key parameters; None is not replaceable, Some(empty) is method-wide.
    pub key: Option<&'static [&'static str]>,
}

/// The shortest form of `value` (Cursor::varint).
pub fn varint(out: &mut Vec<u8>, value: u64) {
    if value < 0x80 {
        out.push(value as u8);
        return;
    }
    let bits = 64 - value.leading_zeros() as usize;
    let n = bits.saturating_sub(4).div_ceil(8).clamp(1, 8);
    let top = if n == 8 { 0 } else { (value >> (8 * n)) as u8 & 0x0f };
    out.push(0x80 | ((n - 1) as u8) << 4 | top);
    out.extend(&value.to_le_bytes()[..n]);
}

pub fn signed(out: &mut Vec<u8>, value: i64) {
    varint(out, zigzag(value));
}

pub fn float(out: &mut Vec<u8>, value: f64) {
    out.extend(value.to_le_bytes());
}

pub fn boolean(out: &mut Vec<u8>, value: bool) {
    out.push(u8::from(value));
}

pub fn bytes(out: &mut Vec<u8>, value: &[u8]) {
    varint(out, value.len() as u64);
    out.extend(value);
}

pub fn text(out: &mut Vec<u8>, value: &str) {
    bytes(out, value.as_bytes());
}

/// What `write` writes, after its length (one byte reserved: one byte below 128, widened when needed).
pub fn sized(out: &mut Vec<u8>, write: impl FnOnce(&mut Vec<u8>)) {
    let at = out.len();
    out.push(0);
    write(out);
    let size = out.len() - at - 1;
    if size < 0x80 {
        out[at] = size as u8;
        return;
    }
    let mut prefix = Vec::with_capacity(9);
    varint(&mut prefix, size as u64);
    out.splice(at..at + 1, prefix);
}

pub fn optional<T>(out: &mut Vec<u8>, value: &Option<T>, write: impl FnOnce(&mut Vec<u8>, &T)) {
    match value {
        Some(v) => {
            out.push(1);
            write(out, v);
        }
        None => out.push(0),
    }
}

pub fn list<T>(out: &mut Vec<u8>, items: &[T], mut write: impl FnMut(&mut Vec<u8>, &T)) {
    varint(out, items.len() as u64);
    items.iter().for_each(|item| write(out, item));
}

/// A list of structs: the count, the element size, the elements packed.
pub fn structs<T>(out: &mut Vec<u8>, items: &[T], size: usize, mut write: impl FnMut(&mut Vec<u8>, &T)) {
    varint(out, items.len() as u64);
    varint(out, size as u64);
    items.iter().for_each(|item| write(out, item));
}

/// An owned value written where a message holds it (`put`: a nested message sized) or (`body`) where a bytes
/// container or a union holds it. The parts' types derive it (helper/protocol/derive); its forms are written here once.
pub trait Put {
    /// A struct's size: a list of them is packed (`structs`).
    const FIXED: Option<usize> = None;
    fn put(&self, out: &mut Vec<u8>);
    fn body(&self, out: &mut Vec<u8>) {
        self.put(out)
    }
}

/// What a list holds: every `Put` but `u8` (a list of u8 is `bytes`, `Vec<u8>`).
pub trait Listed: Put {}

macro_rules! put {
    ($($t:ty => $write:expr),* $(,)?) => {$(
        impl Put for $t {
            fn put(&self, out: &mut Vec<u8>) {
                ($write)(out, self)
            }
        }
    )*};
}
put!(
    u8 => |out, v: &u8| varint(out, u64::from(*v)), u16 => |out, v: &u16| varint(out, u64::from(*v)),
    u32 => |out, v: &u32| varint(out, u64::from(*v)), u64 => |out, v: &u64| varint(out, *v),
    i32 => |out, v: &i32| signed(out, i64::from(*v)), i64 => |out, v: &i64| signed(out, *v),
    f64 => |out, v: &f64| float(out, *v), bool => |out, v: &bool| boolean(out, *v),
    String => |out, v: &String| text(out, v), Vec<u8> => |out, v: &Vec<u8>| bytes(out, v), Value => |out, v: &Value| v.write(out),
);
impl<T: Put> Put for Option<T> {
    fn put(&self, out: &mut Vec<u8>) {
        optional(out, self, |out, v| v.put(out))
    }
}
impl<T: Listed> Put for Vec<T> {
    fn put(&self, out: &mut Vec<u8>) {
        match T::FIXED {
            Some(size) => structs(out, self, size, |out, v| v.body(out)),
            None => list(out, self, |out, v| v.put(out)),
        }
    }
}

/// A struct's field: fixed width, little endian.
pub trait Fixed: Sized {
    const WIDTH: usize;
    fn fixed(&self, out: &mut Vec<u8>);
    fn take(c: &mut Cursor<'_>) -> Option<Self>;
}

macro_rules! fixed {
    ($($t:ty),*) => {$(
        impl Fixed for $t {
            const WIDTH: usize = size_of::<$t>();
            fn fixed(&self, out: &mut Vec<u8>) {
                out.extend(self.to_le_bytes())
            }
            fn take(c: &mut Cursor<'_>) -> Option<Self> {
                Some(<$t>::from_le_bytes(c.fixed()?))
            }
        }
    )*};
}
fixed!(u8, u16, u32, u64, i32, i64, f64);
impl Fixed for bool {
    const WIDTH: usize = 1;
    fn fixed(&self, out: &mut Vec<u8>) {
        out.push(u8::from(*self))
    }
    fn take(c: &mut Cursor<'_>) -> Option<Self> {
        match c.fixed::<1>()?[0] {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}
impl<T: Listed> Listed for Vec<T> {}
impl<T: Put> Listed for Option<T> {}
macro_rules! listed { ($($t:ty),*) => {$( impl Listed for $t {} )*}; }
listed!(u16, u32, u64, i32, i64, f64, bool, String, Vec<u8>, Value);

/// A generated method: its number and name, its params, result, outputs and slot (`()` where it has none).
pub trait Method {
    const ID: u16;
    const NAME: &'static str;
    const STATE: bool = false;
    const KEY: Option<&'static [&'static str]> = None;
    type Params;
    type Result;
    type Output;
    type Slot;
    /// Selected encoded parameters; callers also scope by method, viewer, route and incarnation.
    fn key(_params: &Self::Params) -> Option<Vec<u8>> { None }
}

#[cfg(test)]
#[path = "wire.test.rs"]
mod tests;
