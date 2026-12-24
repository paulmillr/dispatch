//! Channel headers made absolute (README "Channel context"): what `route` and `base` frames set for the frames after
//! them (`Context`), the writer's side, which writes bases and headers as distances from them (`Packer`), and a
//! relay's repacking of a body against its own bases, frames of types it does not know included (`repack`).

use crate::wire::{self, Cursor, Element};
use crate::{Base, BaseId, CLASSES, ChildGroup, Frame, Header, IdRun, InputCheckpoint, Namespace, Route, UnitHeader, VersionRun};

/// The most children a unit names (counts in the protocol are u16: panes, windows, rows).
pub const CHILDREN: u64 = 65535;

/// A unit's key, absolute.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key {
    pub object: u64,
    pub namespace: Namespace,
    pub id: u64,
}

/// A unit's channel header, absolute: its key and version, the (key, version) of every unit it names (of its own
/// object), its recipient input marker and captured input-log checkpoint.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unit {
    pub key: Key,
    pub version: u64,
    pub children: Vec<(Key, u64)>,
    pub input: Option<u64>,
    pub writes: Option<InputCheckpoint>,
}

/// What the frames read so far in a packet (or a local stream) set: the route, the last base's object, the base of
/// each object (its version, the ids of the namespaces it lists).
#[derive(Clone, Debug, Default)]
pub struct Context {
    pub route: u64,
    /// The absolute object selected for a frame adapter (independent of the last base's object).
    pub target: u64,
    /// The selected frame's recipient input marker.
    pub input: Option<u64>,
    /// The selected pane frame's captured recipient checkpoint, independent of drawable version.
    pub writes: Option<InputCheckpoint>,
    /// The selected log frame's age.
    pub age: u64,
    object: u64,
    bases: Vec<Base>,
}

impl Context {
    /// Takes a `route` frame.
    pub fn route(&mut self, r: &Route) {
        self.route = r.route;
    }

    /// Takes a `base` frame: the base of its object, and the object the next headers are distances from.
    pub fn base(&mut self, b: &Base) {
        self.object = b.object;
        self.bases.retain(|x| x.object != b.object);
        self.bases.push(b.clone());
    }

    /// The base id of (object, namespace) and the base version of the object; 0 for what no base gives.
    fn of(&self, object: u64, namespace: Namespace) -> (u64, u64) {
        let Some(b) = self.bases.iter().find(|b| b.object == object) else { return (0, 0) };
        (b.ids.iter().find(|i| i.namespace == namespace).map_or(0, |i| i.id), b.version)
    }

    /// The object a header names: a distance from the last base's.
    pub fn object(&self, distance: i64) -> u64 {
        self.object.wrapping_add(distance as u64)
    }

    /// The distance a header carries for `object`.
    pub fn distance(&self, object: u64) -> i64 {
        object.wrapping_sub(self.object) as i64
    }

    /// Packs a unit header, writing any required bases and keeping this packet's updated context.
    pub fn write(&mut self, out: &mut Vec<u8>, unit: &Unit) -> UnitHeader {
        let mut packer = Packer { context: std::mem::take(self) };
        let header = packer.unit(out, unit);
        *self = packer.context;
        header
    }

    /// A unit header made absolute; None when its children do not resolve (a group's id runs and version runs count
    /// different totals, or the unit names more than `CHILDREN`).
    pub fn unit(&self, h: &UnitHeader) -> Option<Unit> {
        let object = self.object(h.object);
        let (id, version) = self.of(object, h.namespace);
        let version = version.wrapping_add(h.version as u64);
        let total = |runs: &mut dyn Iterator<Item = u64>| runs.map(u128::from).sum::<u128>();
        let mut count = 0;
        for g in &h.children {
            let ids = total(&mut g.ids.iter().map(|r| r.count));
            (ids == total(&mut g.versions.iter().map(|r| r.count))).then_some(())?;
            count += ids;
        }
        (count <= u128::from(CHILDREN)).then_some(())?;
        let mut children = Vec::with_capacity(count as usize);
        for g in &h.children {
            // The first run from the namespace's base id, each later one from the previous run's end.
            let mut end = self.of(object, g.namespace).0;
            let mut versions = g.versions.iter().flat_map(|r| (0..r.count).map(move |_| version.wrapping_sub(r.back)));
            for r in &g.ids {
                let start = end.wrapping_add(r.start as u64);
                for k in 0..r.count {
                    children.push((Key { object, namespace: g.namespace, id: start.wrapping_add(k) }, versions.next().unwrap()));
                }
                end = start.wrapping_add(r.count);
            }
        }
        Some(Unit { key: Key { object, namespace: h.namespace, id: id.wrapping_add(h.id as u64) }, version, children, input: h.input,writes:h.writes })
    }
}

/// The writer's context: the route and bases its frames set so far in this packet (or stream).
#[derive(Clone, Debug, Default)]
pub struct Packer {
    context: Context,
}

impl Packer {
    /// Writes a `route` frame when `route` is not the one in effect.
    pub fn route(&mut self, out: &mut Vec<u8>, route: u64) {
        if route != self.context.route {
            crate::Frame::Route(Route { route }).write(out);
            self.context.route = route;
        }
    }

    /// Writes a `base` for `object` when the packet has none for it yet (at `version`), or when it does not list a
    /// namespace that needs an id: an id of 128 or more (below that, as a distance from 0, it takes one byte).
    fn base(&mut self, out: &mut Vec<u8>, object: u64, ids: &[(Namespace, u64)], version: u64) {
        let old = self.context.bases.iter().find(|b| b.object == object).cloned();
        let listed = |b: &Option<Base>, n: Namespace| b.as_ref().is_some_and(|b| b.ids.iter().any(|i| i.namespace == n));
        let new: Vec<BaseId> = ids.iter().filter(|(n, id)| *id >= 128 && !listed(&old, *n)).map(|(namespace, id)| BaseId { namespace: *namespace, id: *id }).collect();
        if old.is_some() && new.is_empty() {
            return;
        }
        let mut base = old.unwrap_or(Base { object, version, ids: Vec::new() });
        for i in new {
            if !base.ids.iter().any(|x| x.namespace == i.namespace) {
                base.ids.push(i);
            }
        }
        crate::Frame::Base(base.clone()).write(out);
        self.context.base(&base);
    }

    /// The distance a header carries for `object`.
    pub fn object(&self, object: u64) -> i64 {
        self.context.distance(object)
    }

    /// `u`'s header as distances, after writing to `out` the base it needs: its object's, at the first of its units
    /// in the packet, listing the large ids of its namespace and its children's (written again when one is missing).
    pub fn unit(&mut self, out: &mut Vec<u8>, u: &Unit) -> UnitHeader {
        let Key { object, namespace, id } = u.key;
        let ids: Vec<(Namespace, u64)> = std::iter::once((namespace, id)).chain(u.children.iter().map(|(k, _)| (k.namespace, k.id))).collect();
        self.base(out, object, &ids, u.version);
        let mut children: Vec<ChildGroup> = Vec::new();
        // Where the next run's start is measured from: the namespace's base id, then the previous run's end.
        let mut end = 0;
        for (k, v) in &u.children {
            if children.last().is_none_or(|g| g.namespace != k.namespace) {
                children.push(ChildGroup { namespace: k.namespace, ids: Vec::new(), versions: Vec::new() });
                end = self.context.of(object, k.namespace).0;
            }
            let g = children.last_mut().unwrap();
            match g.ids.last_mut() {
                Some(r) if end == k.id => r.count += 1,
                _ => g.ids.push(IdRun { start: k.id.wrapping_sub(end) as i64, count: 1 }),
            }
            end = k.id.wrapping_add(1);
            let back = u.version.wrapping_sub(*v);
            match g.versions.last_mut() {
                Some(r) if r.back == back => r.count += 1,
                _ => g.versions.push(VersionRun { back, count: 1 }),
            }
        }
        let (base_id, base_version) = self.context.of(object, namespace);
        UnitHeader {
            object: self.object(object),
            namespace,
            id: id.wrapping_sub(base_id) as i64,
            version: u.version.wrapping_sub(base_version) as i64,
            children,
            input: u.input,
            writes: u.writes,
        }
    }

    /// Append an independently based body using this packet's bases, preserving payload and nested unknown spans.
    /// None means malformed input; discard the partially built packet then.
    pub fn append(&mut self, out: &mut Vec<u8>, body: &[u8]) -> Option<()> {
        let mut context = Context::default();
        let encoded=|value| { let mut bytes=Vec::new(); wire::varint(&mut bytes,value); bytes };
        for raw in wire::frames(body, &CLASSES) {
            let (kind, class, header, data) = raw?;
            let frame=Frame::read(kind, class, header, data)?;
            match &frame {
                Frame::Route(r) => context.route(r),
                Frame::Base(b) => context.base(b),
                _ => {
                    self.route(out, context.route);
                    // The only base-relative fields: a unit's key, version and children; the others' object.
                    macro_rules! object {
                        ($ty:ident,$h:ident $(,$prefix:ident)*) => {{
                            let object=self.object(context.object($h.object));
                            crate::$ty::rewrite(header?,|field|match field.name {
                                "object"=>Some(encoded(wire::zigzag(object))),
                                $(stringify!($prefix)=>Some(encoded(u64::from($h.$prefix))),)*
                                _=>None,
                            }).expect("validated object header rewrite preserves its prefix")
                        }};
                    }
                    let fresh = match frame.header() {
                        Header::Unit(h) => {
                            let unit = context.unit(&h)?;
                            let fresh=self.unit(out,&unit);
                            crate::UnitHeader::rewrite(header?,|field|match field.name {
                                "object"=>Some(encoded(wire::zigzag(fresh.object))),
                                "namespace"=> { let mut bytes=Vec::new(); fresh.namespace.write(&mut bytes); Some(bytes) },
                                "id"=>Some(encoded(wire::zigzag(fresh.id))),
                                "version"=>Some(encoded(wire::zigzag(fresh.version))),
                                "children"=>field.bytes.map(|groups|wire::map_list(groups,|_,body| {
                                    let group=ChildGroup::decode(body).expect("validated child group");
                                    let delta=context.of(unit.key.object,group.namespace).0.wrapping_sub(self.context.of(unit.key.object,group.namespace).0);
                                    Some(crate::ChildGroup::rewrite(body,|field| {
                                        if field.name!="ids" { return None }
                                        field.bytes.map(|ids|wire::map_list(ids,|at,body| {
                                            if at!=0 { return None }
                                            let run=IdRun::decode(body).expect("validated id run");
                                            let start=run.start.wrapping_add(delta as i64);
                                            Some(crate::IdRun::rewrite(body,|field|(field.name=="start").then(||encoded(wire::zigzag(start)))).expect("validated id run rewrite"))
                                        }).expect("validated id run list"))
                                    }).expect("validated child group rewrite"))
                                }).expect("validated child group list")),
                                _=>None,
                            }).expect("validated unit header rewrite preserves its prefix")
                        }
                        Header::Log(h) => object!(LogHeader,h),
                        Header::Value(h) => object!(ValueHeader,h,id),
                        Header::Stream(h) => object!(StreamHeader,h),
                        _ => header.unwrap_or_default().to_vec(),
                    };
                    out.push(kind);
                    wire::sized(out, |out| {
                        if header.is_some() {
                            wire::bytes(out,&fresh);
                        }
                        out.extend(data);
                    });
                }
            }
        }
        Some(())
    }
}

/// `data` as a type's top-level form, and the bytes after the fields this version knows (fields a newer version
/// appended).
pub fn split<'a, T: Element<'a>>(data: &'a [u8]) -> Option<(T, &'a [u8])> {
    let mut c = Cursor::new(data);
    let v = T::body(&mut c)?;
    Some((v, c.rest()))
}

/// A body as a relay sends it on: its route and base frames replaced by the relay's own, every unit, log item, value
/// and stream header (of a frame type it knows or not) written against those, each header's bytes it does not know
/// and every frame's body unchanged. None when the body does not read whole.
pub fn repack(body: &[u8]) -> Option<Vec<u8>> {
    let (mut packer, mut out) = (Packer::default(), Vec::new());
    packer.append(&mut out, body)?;
    Some(out)
}

#[cfg(test)]
#[path = "context.test.rs"]
mod tests;
