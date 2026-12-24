//! A hostile host's helper against this helper's ssh part and reactor, for every notification kind and
//! every command result kind the schema has (`api::SCHEMA`, iterated: a kind added later is covered as it comes).
//! Each kind gets values the schema's shapes allow with integers at their edges (0, 1, the type's maximum, around
//! powers of two), empty and long strings and lists, repeated list items (repeated ids), counts that do not match
//! their data, truncated and bit-flipped encodings, values naming objects and routes it was not given, answers to
//! calls never asked, and floods. After every batch: this helper's loop has not failed or panicked, route 0 answers,
//! the other host's route answers, the hostile route answers or ended saying why, its relay table stays bounded, and
//! everything the app heard from it is what a correct helper says (`hosted_notify`, `hosted_result`). The hostile host
//! is route 8, on a channel of its own straight into this helper (a host on the ssh channel); route 7, a pane
//! login's behind its launcher, is the other host that must go on. Deterministic:
//! a fixed-seed xorshift; a failure names the seed, the kind and the batch.
//!
//! The default run is short (a few seconds): one seed per test, and one batch per kind (a flood or a mixed batch, in
//! turn). `DISPATCH_HOSTILE_SEEDS=<n>` (read by the tests) runs every batch of every kind for `n` seeds each, the first
//! being the default's: `DISPATCH_HOSTILE_SEEDS=8 cargo test --features dispatch-helper/capture a_hostile_host`.
//! Host state also comes as pieces (a UDP-carried host's state: a root, its chunks, hashes): values made the same way
//! are sent as pieces of the mux, pty and files parts' values, which reassemble, verify by their root, decode and check
//! them as whole ones.
use super::*;
use crate::parts::{Part, helper::Helper};
use messages::schema::{Atom, Form, Shape};

/// xorshift64*: the cases' only source of choice.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 { self.0 ^= self.0 >> 12; self.0 ^= self.0 << 25; self.0 ^= self.0 >> 27; self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) }
    fn below(&mut self, n: u64) -> u64 { if n == 0 { 0 } else { self.next() % n } }
    fn chance(&mut self, one_in: u64) -> bool { self.below(one_in) == 0 }
}

/// An unsigned value at an edge of a `bits`-wide type, or a small one.
fn edge(rng: &mut Rng, bits: u32) -> u64 {
    let max = if bits >= 64 { u64::MAX } else { (1u64 << bits) - 1 };
    match rng.below(8) {
        0 => 0, 1 => 1, 2 => max, 3 => max.saturating_sub(1),
        4 | 5 => { let k = rng.below(u64::from(bits.min(64))) as u32; let p = 1u64.checked_shl(k).unwrap_or(0); [p, p.wrapping_sub(1), p.wrapping_add(1)][rng.below(3) as usize] & max }
        _ => rng.below(8),
    }
}

/// Bytes of a value of `form` as the schema shapes it (`Schema::skip`): mostly well formed, at edges.
struct Maker<'a> { schema: &'a messages::schema::Schema, rng: &'a mut Rng, loose: bool }
impl Maker<'_> {
    fn value(&mut self, form: Form, scalar: &str, fixed: bool, depth: u32, out: &mut Vec<u8>) {
        match form {
            Form::Atom(_, width) if fixed => (0..width).for_each(|_| out.push(if !self.loose || self.rng.chance(2) { self.rng.below(2) as u8 } else { self.rng.next() as u8 })),
            Form::Atom(atom, width) => self.atom(atom, width, scalar, out),
            Form::Named(n) => match &self.schema.types[n] {
                Shape::Enum(width, values) => {
                    let value = if values.is_empty() || self.loose && self.rng.chance(4) { self.rng.below(300) } else { u64::from(values[self.rng.below(values.len() as u64) as usize]) };
                    if fixed { out.extend(&value.to_le_bytes()[..usize::from(*width)]) } else if *width == 1 { out.push(value as u8) } else { messages::wire::varint(out, value) }
                }
                Shape::Flags(mask) => messages::wire::varint(out, if self.rng.chance(3) { self.rng.next() } else { self.rng.next() & mask }),
                Shape::Message(_) | Shape::Struct(_) => { let mut body = Vec::new(); self.body(n, depth, &mut body); self.sized(&body, out) }
                Shape::Union(variants) => {
                    let (tag, inner) = if variants.is_empty() || self.loose && self.rng.chance(8) { (self.rng.below(40) as u16, None) } else { variants[self.rng.below(variants.len() as u64) as usize] };
                    messages::wire::varint(out, u64::from(tag));
                    let mut body = Vec::new();
                    if let Some(inner) = inner { self.top(inner, depth + 1, &mut body) }
                    self.sized(&body, out);
                }
            },
            Form::Optional(inner) => {
                if depth > 6 || self.rng.chance(2) { out.push(0) } else { out.push(1); self.value(*inner, scalar, false, depth + 1, out) }
            }
            Form::List(inner) => {
                let count = if depth > 5 { 0 } else { [0, 1, 2, 3, 5][self.rng.below(5) as usize] };
                let structs = matches!(inner, Form::Named(n) if matches!(self.schema.types[*n], Shape::Struct(_)));
                let mut items: Vec<Vec<u8>> = Vec::new();
                for at in 0..count {
                    // Repeated items: the same ids twice.
                    if at > 0 && self.rng.chance(3) { items.push(items[0].clone()); continue }
                    let mut item = Vec::new();
                    if structs && let Form::Named(n) = inner { self.body(*n, depth + 1, &mut item) } else { self.value(*inner, scalar, false, depth + 1, &mut item) }
                    items.push(item);
                }
                if structs && items.iter().any(|item| item.len() != items[0].len()) { let first = items[0].clone(); items.iter_mut().for_each(|item| *item = first.clone()); }
                // A count that does not match its items, now and then.
                let said = if self.loose && self.rng.chance(16) { count + 1 + self.rng.below(3) } else { count };
                messages::wire::varint(out, said);
                if structs { messages::wire::varint(out, items.first().map_or(0, Vec::len) as u64) }
                items.iter().for_each(|item| out.extend(item));
            }
        }
    }
    fn atom(&mut self, atom: Atom, width: u8, scalar: &str, out: &mut Vec<u8>) {
        match atom {
            Atom::Varint if scalar.starts_with('i') => {
                let bits = u32::from(width.max(1)) * 8;
                let value = match self.rng.below(6) { 0 => 0, 1 => -1, 2 => 1, 3 => if bits >= 64 { i64::MIN } else { -(1i64 << (bits - 1)) }, 4 => if bits >= 64 { i64::MAX } else { (1i64 << (bits - 1)) - 1 }, _ => [(1i64 << 53) + 1, -(1i64 << 53) - 1, 1 << 62][self.rng.below(3) as usize] };
                messages::wire::signed(out, value)
            }
            Atom::Varint => messages::wire::varint(out, edge(self.rng, u32::from(width.max(1)) * 8)),
            Atom::Fixed(8) => out.extend([f64::NAN, f64::INFINITY, -1.0, 0.0, 1e300, 12.5][self.rng.below(6) as usize].to_le_bytes()),
            Atom::Fixed(n) => (0..n).for_each(|_| out.push(if !self.loose || self.rng.chance(2) { self.rng.below(2) as u8 } else { self.rng.next() as u8 })),
            Atom::Bytes => {
                let text: Vec<u8> = match self.rng.below(9) {
                    0 => Vec::new(), 1 => b".".to_vec(), 2 => b"..".to_vec(), 3 => b"a/b".to_vec(), 4 => vec![b'x'; 5000],
                    5 => "\u{1b}]0;title\u{7}".as_bytes().to_vec(), 6 if self.loose && scalar != "string" => vec![0xff, 0, 0xfe], _ => format!("id-{}", self.rng.below(4)).into_bytes(),
                };
                messages::wire::bytes(out, &text)
            }
            Atom::Value => if self.rng.chance(2) { out.push(0) } else { out.push(3); messages::wire::varint(out, edge(self.rng, 64)) },
            Atom::Frame => { out.push(1 + self.rng.below(3) as u8); messages::wire::bytes(out, &[0; 3]) }
        }
    }
    /// A message's or struct's fields, concatenated; a message's trailing fields left out now and then.
    fn body(&mut self, n: usize, depth: u32, out: &mut Vec<u8>) {
        let (fields, fixed) = match &self.schema.types[n] { Shape::Message(fields) => (*fields, false), Shape::Struct(fields) => (*fields, true), _ => unreachable!("a body is a message's or a struct's") };
        let keep = if fixed || depth > 6 || !self.rng.chance(6) { fields.len() } else { self.rng.below(fields.len() as u64 + 1) as usize };
        for field in &fields[..keep] { self.value(field.form, field.scalar, fixed, depth + 1, out) }
    }
    /// A payload: a message's body as it is (unsized), anything else as its form encodes it.
    fn top(&mut self, form: Form, depth: u32, out: &mut Vec<u8>) {
        match form { Form::Named(n) if matches!(self.schema.types[n], Shape::Message(_) | Shape::Struct(_)) => self.body(n, depth, out), form => self.value(form, "", false, depth, out) }
    }
    fn sized(&mut self, body: &[u8], out: &mut Vec<u8>) {
        // A length that does not match, now and then.
        let said = if self.loose && self.rng.chance(24) { body.len() as u64 + 1 + self.rng.below(4) } else { body.len() as u64 };
        messages::wire::varint(out, said);
        out.extend(body);
    }
}

/// The variable that asks for the long run, and its seeds: `first` alone by default.
const LONG: &str = "DISPATCH_HOSTILE_SEEDS";
fn seeds(first: u64) -> Vec<u64> {
    let count = std::env::var(LONG).ok().map(|n| n.parse::<u64>().unwrap_or_else(|_| panic!("{LONG} is a count of seeds")).max(1)).unwrap_or(1);
    (0..count).map(|k| first.wrapping_add(k.wrapping_mul(0x9e37_79b9_7f4a_7c15))).collect()
}
/// Whether every batch of every kind runs (the long run), not one batch a kind.
fn long() -> bool { std::env::var_os(LONG).is_some() }

/// `count` payloads of `form` for one kind: made, then some truncated and some with a bit flipped.
fn payloads(rng: &mut Rng, form: Form, count: usize) -> Vec<Vec<u8>> {
    let mut made = Vec::new();
    // Half strict (counts and lengths that match, known tags: values that read, at their edges), half loose.
    for at in 0..count { let mut bytes = Vec::new(); Maker { schema: &api::SCHEMA, rng, loose: at % 2 == 1 }.top(form, 0, &mut bytes); made.push(bytes); }
    let broken: Vec<Vec<u8>> = made.iter().map(|bytes| {
        let mut bytes = bytes.clone();
        if bytes.is_empty() { return vec![0xff] }
        if rng.chance(2) { bytes.truncate(rng.below(bytes.len() as u64) as usize) } else { let at = rng.below(bytes.len() as u64) as usize; bytes[at] ^= 1 << rng.below(8) }
        bytes
    }).collect();
    made.into_iter().chain(broken).collect()
}

/// The helper's parts that read a host's values, beside the ssh part (parts.rs's order), with the app's objects open
/// on host route 8: mux backends 1, pty 2, git 3, files 4, chat list 5 (the opens go to the host; it may answer them).
fn fixture(cache: &std::path::Path) -> Two {
    let helper = Helper::fixture(false);
    let client = crate::parts::mux::Client::new(&helper);
    let parts: Vec<Box<dyn Part>> = vec![
        Box::new(crate::parts::git::Git::new(helper.clone()).unwrap()),
        Box::new(crate::parts::mux::Mux::new(helper.clone(), Default::default(), client.clone()).unwrap()),
        Box::new(crate::parts::files::Files::new(helper.clone(), cache).unwrap()),
        Box::new(crate::parts::chat::Chat::new(helper.clone())),
        Box::new(crate::parts::stats::Stats::new(helper.clone()).unwrap()),
        Box::new(crate::parts::pty::Pty::new(helper, client)),
    ];
    let mut two = Two::beside(parts);
    two.host.idle = 2;
    let opens = [
        (commands::MuxOpen::PART, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 1, key: api::MuxKey::Backends }.encoded()),
        (commands::PtyOpen::PART, commands::PtyOpen::ID, api::PtyOpenParams { object: 2, pane: 1, ..Default::default() }.encoded()),
        (commands::GitOpen::PART, commands::GitOpen::ID, api::GitOpenParams { object: 3, key: api::GitKey { root: b"/repo".to_vec(), ..Default::default() } }.encoded()),
        (commands::FilesOpen::PART, commands::FilesOpen::ID, api::FilesOpenParams { object: 4, path: b"/remote".to_vec(), deep: false }.encoded()),
        (commands::ChatOpen::PART, commands::ChatOpen::ID, api::ChatOpenParams { object: 5, key: api::ChatKey::List }.encoded()),
    ];
    let calls = opens.into_iter().enumerate().map(|(at, (part, command, params))| Envelope::Call(api::EnvelopeCall { route: H, call: 900 + at as u64, part, command, params })).collect();
    two.host.step(calls);
    two.host.run();
    two
}

/// The hostile host's route, and the other host's.
const H: u64 = 8;
const O: u64 = 7;

/// What the case left: its route's end said why, or its route goes on.
enum Left { Ended, On }

/// The checks after a batch (`what`): see the module's comment. `asked`: the (part, command) of each of the app's calls
/// on the hostile route by its number, to read their answers with.
fn check(two: &mut Two, heard: &[Envelope], asked: &BTreeMap<u64, (u16, u16)>, what: &str) -> Left {
    for envelope in heard.iter().filter(|e| surface::route(e) == Some(H)) {
        match envelope {
            Envelope::Notify(n) => {
                let mut data = n.data.clone();
                assert_eq!(hosted_notify(n.part, n.notify, &mut data), Ok(None), "{what}: the app heard {}.{} that no correct helper sends", n.part, n.notify);
                assert_eq!(data, n.data);
            }
            Envelope::Result(r) => if let (Outcome::Ok(bytes), Some((part, command))) = (&r.outcome, asked.get(&r.call)) {
                assert_eq!(hosted_result(*part, *command, bytes), Ok(()), "{what}: the app's call {} was answered with what no correct helper answers", r.call);
            },
            _ => {}
        }
    }
    // Route 0 answers: a call of a part nobody serves is answered at once (Unsupported).
    two.host.heard.clear();
    two.host.step(vec![Envelope::Call(api::EnvelopeCall { route: 0, call: 77, part: 999, command: 1, params: Vec::new() })]);
    assert!(two.host.heard.iter().any(|e| matches!(e, Envelope::Result(r) if r.route == 0 && r.call == 77)), "{what}: route 0 no longer answers");
    two.untouched(O);
    // Its relay table: what the host said made no calls or objects beyond its bounds.
    let (tables, admitted) = two.host.reactor.test_tables();
    assert!(admitted <= 1, "{what}: {admitted} of the app's calls on route 0 are open");
    for (route, [pending, calls, asked, objects]) in tables {
        assert!(pending <= 64 && calls <= 64 && asked <= 64 && objects <= 8, "{what}: route {route}'s table grew: {pending} pending, {calls} calls, {asked} asked, {objects} objects");
    }
    if ended(heard, H) {
        let why = heard.iter().find_map(|e| match e { Envelope::Notify(n) if n.route == 0 => match Notify::read(n.part, n.notify, &n.data) { Some(Notify::Ssh(notify::Ssh::Ended(e))) if e.route == H => Some(e.why), _ => None }, _ => None });
        assert!(why.is_some_and(|why| !why.is_empty()), "{what}: route {H} ended without saying why");
        return Left::Ended
    }
    // The hostile route answers the app: its call reaches the host and the answer the app.
    two.came(H);
    two.host.heard.clear();
    let open = api::MuxOpenParams { features: None, object: 6, key: api::MuxKey::Backends }.encoded();
    two.host.step(vec![Envelope::Call(api::EnvelopeCall { route: H, call: 12, part: commands::MuxOpen::PART, command: commands::MuxOpen::ID, params: open })]);
    two.host.run();
    let opens = |came: Vec<Envelope>| came.into_iter().filter_map(|e| match e { Envelope::Call(c) if c.route == 0 && c.part == commands::MuxOpen::PART => Some(c.call), _ => None }).collect::<Vec<u64>>();
    let mut asked = opens(two.came(H));
    if asked.is_empty() && !ended(&two.host.heard, H) {
        // A host that said what it took (ssh.received) is paced from then on: one that then stops saying so is sent
        // nothing more, its own route waiting. Said honestly, what waited goes.
        let took = notice(Notify::Ssh(notify::Ssh::Received(messages::api::SshReceived { bytes: two.took })));
        two.host.heard.clear();
        let heard = two.sends(H, &[took]);
        two.host.heard = heard;
        two.host.run();
        asked = opens(two.came(H));
    }
    let Some(&call) = asked.last() else {
        // Its end may come as it is asked (an answer it owed ran out): ended, saying why, is fine too.
        assert!(ended(&two.host.heard, H), "{what}: the app's call on the hostile route did not reach its host, and the route did not end");
        return Left::Ended
    };
    let answered = two.sends(H, &[Envelope::Result(EnvelopeResult { route: 0, call, outcome: Outcome::Ok(Vec::new()) })]);
    if ended(&answered, H) { return Left::Ended }
    assert!(answered.iter().any(|e| matches!(e, Envelope::Result(r) if r.route == H && r.call == 12)), "{what}: the hostile route no longer answers the app");
    two.host.step(vec![Envelope::Call(api::EnvelopeCall { route: H, call: 13, part: commands::MuxClose::PART, command: commands::MuxClose::ID, params: api::MuxCloseParams { object: 6 }.encoded() })]);
    two.host.run();
    let closes: Vec<Envelope> = two.came(H).into_iter().filter_map(|e| match e { Envelope::Call(c) if (c.part, c.command) == (commands::MuxClose::PART, commands::MuxClose::ID) => Some(Envelope::Result(EnvelopeResult { route: 0, call: c.call, outcome: Outcome::Ok(Vec::new()) })), _ => None }).collect();
    if ended(&two.sends(H, &closes), H) { return Left::Ended }
    Left::On
}

/// Every notification kind of `parts` (all when empty), hostile, at `seed`; then floods of each.
fn notifications(parts: &[u16], seed: u64) {
    let cache = root(&format!("hostile-notify-{seed}"));
    let mut rng = Rng(seed);
    let mut two = fixture(&cache);
    let kinds: Vec<(u16, u16, Form)> = api::SCHEMA.notifies.iter().copied().filter(|(part, ..)| parts.is_empty() || parts.contains(part)).collect();
    assert!(!kinds.is_empty());
    let (mut ends, mut relayed, mut sent) = (0, 0, 0);
    for (index, &(part, id, form)) in kinds.iter().enumerate() {
        for (batch, flood) in [(0, false), (1, true)] {
            // By default one batch a kind, a flood for every other one.
            if !long() && (index + batch) % 2 == 1 { continue }
            let what = format!("seed {seed:#x}, notification {part}.{id} (kind {index}), batch {batch}");
            let payloads = if flood { let one = payloads(&mut rng, form, 1).swap_remove(0); vec![one; 256] } else { payloads(&mut rng, form, 8) };
            // Its route field: the host's own (0), a host behind it, another host's number here.
            let envelopes: Vec<Envelope> = payloads.into_iter().map(|data| Envelope::Notify(api::EnvelopeNotify { route: [0, 0, 3, 8][rng.below(4) as usize], part, notify: id, data })).collect();
            sent += envelopes.len();
            let went = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let heard = two.sends(H, &envelopes);
                relayed += on(&heard, H).len();
                check(&mut two, &heard, &BTreeMap::new(), &what)
            }));
            match went {
                Ok(Left::On) => {}
                Ok(Left::Ended) => { ends += 1; two = fixture(&cache) }
                Err(panic) => { eprintln!("hostile fixture failed: {what}"); std::panic::resume_unwind(panic) }
            }
        }
    }
    eprintln!("hostile fixture, seed {seed:#x}: {} notification kinds, {sent} notifications sent, {relayed} relayed to the app, {ends} routes ended", kinds.len());
    drop(two);
    let _ = std::fs::remove_dir_all(cache);
}

/// Every command of `parts` with a result: the app asks it on the hostile route (params as their kind's defaults), the host answers
/// each call with a hostile result (made, truncated, flipped), then answers calls never asked.
fn results(parts: &[u16], seed: u64) {
    let cache = root(&format!("hostile-result-{seed}"));
    let mut rng = Rng(seed);
    let mut two = fixture(&cache);
    let kinds: Vec<(u16, u16, Form)> = api::SCHEMA.commands.iter().filter_map(|&(part, id, _, result)| Some((part, id, result?))).filter(|(part, ..)| parts.is_empty() || parts.contains(part)).collect();
    assert!(!kinds.is_empty());
    let mut call = 1000u64;
    let mut undriven = Vec::new();
    for (index, &(part, id, form)) in kinds.iter().enumerate() {
        let what = format!("seed {seed:#x}, result of {part}.{id} (kind {index})");
        let payloads = payloads(&mut rng, form, 3);
        let went = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut asked = BTreeMap::new();
            let calls: Vec<Envelope> = payloads.iter().map(|_| { call += 1; asked.insert(call, (part, id)); Envelope::Call(api::EnvelopeCall { route: H, call, part, command: id, params: Vec::new() }) }).collect();
            two.host.heard.clear();
            two.host.step(calls);
            two.host.run();
            let mut heard = std::mem::take(&mut two.host.heard);
            let numbers: Vec<u64> = two.came(H).into_iter().filter_map(|e| match e { Envelope::Call(c) if (c.part, c.command) == (part, id) => Some(c.call), _ => None }).collect();
            if numbers.is_empty() { return (Left::On, false) }
            let mut answers: Vec<Envelope> = numbers.iter().zip(payloads.iter().cycle()).map(|(&call, bytes)| Envelope::Result(EnvelopeResult { route: 0, call, outcome: Outcome::Ok(bytes.clone()) })).collect();
            // Answers to calls never asked, and a second answer to one that was.
            answers.extend([numbers[0], numbers[0] + 5_000, u64::MAX, 0].map(|call| Envelope::Result(EnvelopeResult { route: 0, call, outcome: Outcome::Ok(payloads[0].clone()) })));
            heard.extend(two.sends(H, &answers));
            (check(&mut two, &heard, &asked, &what), true)
        }));
        match went {
            Ok((left, driven)) => {
                if !driven { undriven.push((part, id)) }
                if matches!(left, Left::Ended) { two = fixture(&cache) }
            }
            Err(panic) => { eprintln!("hostile fixture failed: {what}"); std::panic::resume_unwind(panic) }
        }
    }
    eprintln!("hostile fixture, seed {seed:#x}: {} result kinds, {} not forwarded to the host with default params: {undriven:?}", kinds.len(), undriven.len());
    drop(two);
    let _ = std::fs::remove_dir_all(cache);
}

/// Values of the parts that keep a host's state, made as the notifications' are (each kind's type, `api::SCHEMA`), sent
/// as that state's pieces for the object the app opened: a root and its chunks, whole and verified, so the part puts the
/// value back together and reads it. A value that reads is made the opened object's (its key and object), so it goes
/// on to the part's checks and use; one that does not read is shown to nobody. Some batches lose a chunk, or repeat the
/// root, before the rest come.
fn pieces(seed: u64) {
    type Fix = fn(Vec<u8>) -> Vec<u8>;
    type Carry = fn(::state::Notify) -> Notify;
    macro_rules! carry { ($part:ident) => { (|piece| Notify::$part(match piece {
        ::state::Notify::Root(v) => notify::$part::Root(v), ::state::Notify::Chunk(v) => notify::$part::Chunk(v),
        ::state::Notify::Hashes(v) => notify::$part::Hashes(v), ::state::Notify::Gone(v) => notify::$part::Gone(v),
    })) as Carry } }
    // The fixture's opens: mux backends 1, pty 2 (pane 1), files 4 (/remote).
    let kinds: [(&str, u32, Fix, Carry); 3] = [
        ("mux_value", 1, |bytes| match api::MuxValue::decode(&bytes) {
            Some(mut value) => {
                value.key = api::MuxKey::Backends;
                match &mut value.update { api::MuxUpdate::Backends(v) => v.value.object = 1, api::MuxUpdate::Tree(v) => v.value.object = 1, _ => {} }
                value.encoded()
            }
            None => bytes,
        }, carry!(Mux)),
        ("pty_value", 2, |bytes| match api::PtyValue::decode(&bytes) {
            Some(mut value) => { value.key = api::PtyOpenParams { object: 2, pane: 1, ..Default::default() }; value.update.object = 2; value.encoded() }
            None => bytes,
        }, carry!(Pty)),
        ("files_listings", 4, |bytes| match api::FilesListings::decode(&bytes) {
            Some(mut value) => { value.key = api::FilesOpenParams { object: 4, path: b"/remote".to_vec(), deep: false }; value.encoded() }
            None => bytes,
        }, carry!(Files)),
    ];
    let cache = root(&format!("hostile-pieces-{seed}"));
    let mut rng = Rng(seed);
    let mut two = fixture(&cache);
    let (mut ends, mut relayed, mut sent, mut version) = (0, 0, 0, 0u64);
    for (name, object, fix, carry) in kinds {
        let form = Form::Named(api::SCHEMA.names.iter().position(|n| *n == name).unwrap_or_else(|| panic!("the schema has no {name}")));
        for batch in 0..if long() { 4 } else { 1 } {
            let what = format!("seed {seed:#x}, {name} in pieces, batch {batch}");
            let mut envelopes = Vec::new();
            for bytes in payloads(&mut rng, form, 4) {
                version += 1;
                let value = ::state::State::new(version, &fix(bytes));
                let mut each: Vec<Envelope> = [value.announce(object)].into_iter().chain(value.push(object, &::state::runs(0..value.len()))).map(|piece| notice(carry(piece))).collect();
                // A chunk lost (its value never completes: the part asks for it), or the root again before the chunks.
                if each.len() > 2 && rng.chance(4) { each.remove(1 + rng.below(each.len() as u64 - 1) as usize); }
                if rng.chance(4) { let root = each[0].clone(); each.insert(1, root); }
                envelopes.extend(each);
            }
            sent += envelopes.len();
            let went = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let heard = two.sends(H, &envelopes);
                relayed += on(&heard, H).len();
                check(&mut two, &heard, &BTreeMap::new(), &what)
            }));
            match went {
                Ok(Left::On) => {}
                Ok(Left::Ended) => { ends += 1; two = fixture(&cache) }
                Err(panic) => { eprintln!("hostile fixture failed: {what}"); std::panic::resume_unwind(panic) }
            }
        }
    }
    eprintln!("hostile fixture, seed {seed:#x}: {sent} state pieces sent, {relayed} relayed to the app, {ends} routes ended");
    drop(two);
    let _ = std::fs::remove_dir_all(cache);
}

const SEED: u64 = 0x5eed_0d15_7a7c_4001;
#[test] fn a_hostile_hosts_pty_notifications_end_at_most_its_route() { seeds(SEED).into_iter().for_each(|seed| notifications(&[commands::PtyOpen::PART], seed)) }
#[test] fn a_hostile_hosts_mux_notifications_end_at_most_its_route() { seeds(SEED + 1).into_iter().for_each(|seed| notifications(&[commands::MuxOpen::PART], seed)) }
#[test] fn a_hostile_hosts_git_and_files_notifications_end_at_most_its_route() { seeds(SEED + 2).into_iter().for_each(|seed| notifications(&[commands::GitOpen::PART, commands::FilesOpen::PART], seed)) }
#[test] fn a_hostile_hosts_chat_and_stats_notifications_end_at_most_its_route() { seeds(SEED + 3).into_iter().for_each(|seed| notifications(&[commands::ChatOpen::PART, commands::StatsGet::PART], seed)) }
#[test] fn a_hostile_hosts_other_notifications_end_at_most_its_route() {
    let mine = [commands::PtyOpen::PART, commands::MuxOpen::PART, commands::GitOpen::PART, commands::FilesOpen::PART, commands::ChatOpen::PART, commands::StatsGet::PART];
    let others: Vec<u16> = api::SCHEMA.notifies.iter().map(|n| n.0).filter(|part| !mine.contains(part)).collect();
    seeds(SEED + 4).into_iter().for_each(|seed| notifications(&others, seed))
}
#[test] fn a_hostile_hosts_results_end_at_most_its_route() { seeds(SEED + 5).into_iter().for_each(|seed| results(&[], seed)) }
#[test] fn a_hostile_hosts_state_pieces_end_at_most_its_route() { seeds(SEED + 6).into_iter().for_each(pieces) }
