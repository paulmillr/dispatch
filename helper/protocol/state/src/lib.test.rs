use crate::hash::{Hash, Step, Tree, Walk, leaf};
use crate::link::{Link, Rng, spoil};
use crate::*;
use messages::api::{Envelope, EnvelopeNotify};
use std::collections::BTreeSet;

/// The object id every test state goes under (the state machine never reads it: the driver routes by it).
const OBJECT: u32 = 7;

/// A real store's interface with deliberately little room for chunks waiting on an earlier one.
#[derive(Default)]
struct Small(Vec<Vec<u8>>);
impl Store for Small {
    const SPARES: usize = 2;
    const MAX_CHUNKS: usize = 1024;
    fn chunk(&self, index: usize) -> std::io::Result<Option<std::borrow::Cow<'_, [u8]>>> { self.0.chunk(index) }
    fn put(&mut self, index: usize, data: Vec<u8>) -> std::io::Result<()> { self.0.put(index,data) }
    fn truncate(&mut self, count: usize) -> std::io::Result<()> { self.0.truncate(count); Ok(()) }
}

/// A full buffer retains the lowest indices, regardless of arrival order or repeated chunks.
#[test]
fn spares_keep_the_lowest_indices() {
    let mut replica = Replica::from(State { version:0, chunks:Small::default(), tree:Tree::new(Vec::new()) });
    let source = State::new(1, &include_bytes!("../Cargo.toml").repeat(32));
    for index in [5,3,4,1,1,0,2] {
        replica.apply(Notify::Chunk(StateChunk { object:OBJECT,index,data:source.chunk(index as usize).unwrap().to_vec() }));
    }
    assert_eq!(replica.spares, BTreeMap::from([(0,source.chunk(0).unwrap().to_vec()),(1,source.chunk(1).unwrap().to_vec())]));
}

/// Random loss, reorder and duplicates with a two-chunk spare buffer still recover the sender's whole value.
#[test]
fn a_small_spare_buffer_converges() {
    for seed in 0..100 {
        let mut rng = Rng(seed);
        let bytes = include_bytes!("../Cargo.toml").repeat(16 + rng.below(16));
        let sender = State::new(1,&bytes);
        let mut replica = Replica::from(State { version:0, chunks:Small::default(), tree:Tree::new(Vec::new()) });
        let link = Link { loss:30,double:40,delay:50,spoil:0 };
        let (mut up,mut down,mut late_up,mut late_down) = (Vec::new(),sender.push(OBJECT,&vec![(0,sender.len() as u64)]),Vec::new(),Vec::new());
        let mut resend = Resend::default();
        for piece in &down { resend.sent(piece,0); }
        let mut now = 0;
        for _ in 0..300 {
            for piece in link.carry(&mut rng,std::mem::take(&mut down),&mut late_down,|_,_| {}) {
                replica.apply(piece);
                assert!(replica.spares.len() <= Small::SPARES);
            }
            up.extend(replica.reply(OBJECT));
            now = resend.deadline().unwrap_or(now).max(now + 1_000);
            for command in link.carry(&mut rng,std::mem::take(&mut up),&mut late_up,|_,_| {}) {
                if !resend.heard(&command,now) { continue }
                match sender.answer(&command) {
                    Answer::Reply(piece) => down.push(piece),
                    Answer::Stream(runs) if !runs.is_empty() => down.extend(sender.push(OBJECT,&runs)),
                    Answer::Stream(_) => {},
                }
            }
            if resend.poll(now) { down.push(sender.announce(OBJECT)); }
            for piece in &down { resend.sent(piece,now); }
            if replica.complete() && resend.deadline().is_none() && down.is_empty() { break }
        }
        assert_eq!(replica.state().map(|state|state.chunks.0.concat()),Some(bytes),"seed {seed}");
    }
}

/// Sizes around the tree's group boundaries (one group, a full one, two levels), off chunk boundaries too.
fn content(rng: &mut Rng) -> Vec<u8> {
    let chunks = [0, 1, 2, 7, 127, 128, 129, 300][rng.below(8)];
    let len = (chunks * CHUNK).saturating_sub(rng.below(2) * rng.below(CHUNK));
    rng.bytes(len)
}

/// A few overwrites, inserts, removals, appends or truncations: what an edited file or a grown scrollback looks like.
fn edit(rng: &mut Rng, mut bytes: Vec<u8>) -> Vec<u8> {
    for _ in 0..1 + rng.below(3) {
        let at = rng.below(bytes.len() + 1);
        let n = rng.below(3 * CHUNK);
        match rng.below(5) {
            0 => { let end = (at + n).min(bytes.len()); let fresh = rng.bytes(end - at); bytes[at..end].copy_from_slice(&fresh) }
            1 => drop(bytes.splice(at..at, rng.bytes(n))),
            2 => drop(bytes.drain(at..(at + n).min(bytes.len()))),
            3 => bytes.extend(rng.bytes(n)),
            _ => bytes.truncate(at),
        }
    }
    bytes
}

fn state(bytes: &[u8]) -> State {
    let mut state = State::default();
    state.set(bytes);
    state
}

/// Answers what arrived and sends what is queued, the root first (`announce`, or with any chunk); returns the chunk
/// positions sent.
fn serve(sender: &State, announce: bool, commands: Vec<Command>, queue: &mut BTreeSet<usize>, out: &mut Vec<Notify>) -> Vec<usize> {
    for command in commands {
        match sender.answer(&command) {
            Answer::Reply(notify) => out.push(notify),
            Answer::Stream(runs) => *queue = positions(&runs).collect(),
        }
    }
    let sent: Vec<usize> = std::mem::take(queue).into_iter().collect();
    if announce || !sent.is_empty() { out.extend(sender.push(OBJECT, &runs(sent.iter().copied()))) }
    sent
}

/// Random states and edits over a link that loses, doubles, reorders and spoils, with the sender changing during the
/// first rounds (pushing its changed chunks or not; in some seeds building its state again instead, as a sender that
/// keeps none between reads, its version from one counter): the sender announces every round or (quiet) only on a
/// change and every tenth round, else only with its answers. The replica ends at the sender's exact state, and every
/// state it completes on the way is one the sender had, never older than the one before.
#[test]
fn converges() {
    for seed in 0..300 {
        let mut rng = Rng(seed);
        let link = [Link { loss: 0, double: 0, delay: 0, spoil: 0 }, Link { loss: 20, double: 10, delay: 10, spoil: 5 }, Link { loss: 50, double: 30, delay: 30, spoil: 20 }][seed as usize % 3];
        let (rebuild, quiet) = (seed / 3 % 2 == 1, seed / 6 % 2 == 1);
        let mut bytes = content(&mut rng);
        let mut sender = state(&bytes);
        let mut versions = vec![sender.clone()];
        let mut replica = if rng.chance(50) { Replica::default() } else { Replica::from(state(&edit(&mut rng, bytes.clone()))) };
        let (mut queue, mut up, mut down, mut late_up, mut late_down) = (BTreeSet::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut shown = 0;
        for round in 0..300 {
            let changed = round < 6 && rng.chance(30);
            if changed {
                bytes = edit(&mut rng, bytes);
                let runs = if rebuild && rng.chance(50) {
                    sender = State::new(sender.version() + 1 + rng.below(3) as u64, &bytes);
                    vec![(0, sender.len() as u64)]
                } else {
                    sender.set(&bytes)
                };
                if rng.chance(50) { queue.extend(positions(&runs)) }
                versions.push(sender.clone());
            }
            let commands = link.carry(&mut rng, std::mem::take(&mut up), &mut late_up, |_, _| {});
            serve(&sender, !quiet || changed || round % 10 == 0, commands, &mut queue, &mut down);
            for notify in link.carry(&mut rng, std::mem::take(&mut down), &mut late_down, spoil) {
                if replica.apply(notify) {
                    let held = replica.state().unwrap();
                    assert!(held.version() >= shown, "seed {seed}: went back from {shown} to {}", held.version());
                    assert_eq!(Some(held), versions.iter().find(|v| v.version() == held.version()), "seed {seed}");
                    shown = held.version();
                }
            }
            up.extend(replica.ask(OBJECT));
            if !replica.complete() { up.push(replica.have(OBJECT)) }
        }
        assert_eq!(replica.state(), Some(&sender), "seed {seed}");
        assert_eq!(replica.progress(), (sender.len(), sender.len()), "seed {seed}");
    }
}

/// After an edit, over a clean link, exactly the chunks that changed travel, each once, and `set` names exactly those.
#[test]
fn diff() {
    for seed in 0..200 {
        let mut rng = Rng(seed);
        let old = content(&mut rng);
        let new = edit(&mut rng, old.clone());
        let (cuts, before): (Vec<&[u8]>, Vec<&[u8]>) = (cut(&new).collect(), cut(&old).collect());
        let expected: Vec<usize> = (0..cuts.len()).filter(|&i| before.get(i) != Some(&cuts[i])).collect();
        let mut sender = state(&old);
        let changed = sender.set(&new);
        assert_eq!(positions(&changed).collect::<Vec<_>>(), expected, "seed {seed}");
        let mut replica = Replica::from(state(&old));
        let sent = sync(&mut replica, &sender);
        assert_eq!((replica.state(), sent), (Some(&sender), expected), "seed {seed}");
    }
}

/// Everything older states sent (each its root, then its chunks in any order), arriving after a newer state
/// completed, leaves the replica at the newer state.
#[test]
fn late() {
    for seed in 0..100 {
        let mut rng = Rng(seed);
        let mut bytes = content(&mut rng);
        let mut versions = vec![state(&bytes)];
        for _ in 0..3 {
            bytes = edit(&mut rng, bytes);
            let mut next = versions.last().unwrap().clone();
            next.set(&bytes);
            versions.push(next);
        }
        let newest = versions.pop().unwrap();
        let mut replica = Replica::default();
        sync(&mut replica, &newest);
        let mut completed = Vec::new();
        for old in &versions {
            let mut push = old.push(OBJECT, &vec![(0, old.len() as u64)]);
            rng.shuffle(&mut push[1..]);
            completed.extend(push.into_iter().map(|notify| replica.apply(notify)).filter(|done| *done));
        }
        assert_eq!((replica.state(), completed), (Some(&newest), vec![]), "seed {seed}");
    }
}

/// Rounds over a clean link until nothing moves; returns the chunk positions sent, sorted.
fn sync(replica: &mut Replica, sender: &State) -> Vec<usize> {
    let (mut queue, mut up, mut sent) = (BTreeSet::new(), Vec::new(), Vec::new());
    for _ in 0..20 {
        let mut down = Vec::new();
        sent.extend(serve(sender, true, std::mem::take(&mut up), &mut queue, &mut down));
        for notify in down { replica.apply(notify); }
        up.extend(replica.ask(OBJECT));
        if !replica.complete() { up.push(replica.have(OBJECT)) }
    }
    sent.sort_unstable();
    sent
}

/// The walk yields exactly the leaves that differ from the local tree (or lie past its end), with the remote hashes,
/// for trees of one, two and three levels.
#[test]
fn walk() {
    for seed in 0..100 {
        let mut rng = Rng(seed);
        let count = [0, 1, 127, 128, 129, 300, 16384, 16385][rng.below(8)];
        let local: Vec<Hash> = (0..count).map(|_| rng.next().to_le_bytes()).collect();
        let mut remote = local.clone();
        if rng.chance(30) { remote.truncate(rng.below(count + 1)) }
        if rng.chance(30) { remote.extend((0..rng.below(200)).map(|_| rng.next().to_le_bytes())) }
        for _ in 0..rng.below(20) { if !remote.is_empty() { let at = rng.below(remote.len()); remote[at] = rng.next().to_le_bytes() } }
        let (tree, other) = (Tree::new(local.clone()), Tree::new(remote.clone()));
        let mut walk = Walk::new(remote.len(), other.root());
        let mut found = Vec::new();
        for _ in 0..=remote.len() + other.len() {
            match walk.next(&tree) {
                Some(Step::Leaf { index, hash }) => found.push((index, hash)),
                Some(Step::Children { node, .. }) => assert!(walk.accept(other.children(node).unwrap())),
                None => break,
            }
        }
        found.sort_unstable();
        let expected: Vec<_> = remote.iter().enumerate().filter(|(i, hash)| local.get(*i) != Some(*hash)).map(|(i, hash)| (i, *hash)).collect();
        assert_eq!(found, expected, "seed {seed}");
    }
}

/// The largest chunk as the link carries it (a size-prefixed envelope with a part's notification holding it, the
/// part's and notification's ids below 128), its route, object and index at their largest, fills the datagram with the
/// outer layer exactly.
#[test]
fn size() {
    let chunk = StateChunk { object: u32::MAX, index: u64::MAX, data: vec![0; CHUNK] };
    let envelope = Envelope::Notify(EnvelopeNotify { route: u64::MAX, part: 0x7f, notify: 0x7f, data: chunk.encoded() });
    let mut element = Vec::new();
    messages::wire::sized(&mut element, |out| envelope.write(out));
    assert_eq!(NONCE + TAG + STAMPS + element.len(), DATAGRAM);
    assert_eq!(cut(&vec![0; 2 * CHUNK + 1]).map(<[u8]>::len).collect::<Vec<_>>(), [CHUNK, CHUNK, 1]);
}

/// A sender answers a get_hashes about another state, or for a node its tree lacks, with its root; a have/need set gets
/// its root back, with the chunks the set lacks of its count (whatever state the set was about: a receiver behind holds
/// candidates by position) or, lacking none, as the reply; the ack (its root, every chunk) gets nothing.
#[test]
fn answers() {
    let sender = state(&Rng(1).bytes(3 * CHUNK));
    let other = leaf(b"other");
    let get = |object, root: Hash, level, index| Command::GetHashes(StateGetHashesParams { object, root: root.to_vec(), level, index });
    let have = |object, root: Hash, count, held| Command::Have(StateHaveParams { object, root: root.to_vec(), count, held });
    let replies: Vec<Answer> = [
        get(1, sender.root(), 1, 0),
        get(2, other, 1, 0),
        get(3, sender.root(), 0, 0),
        have(4, sender.root(), 3, vec![(1, 1)]),
        have(5, sender.root(), 3, vec![(0, 3)]),
        have(6, other, 0, vec![]),
        have(7, other, 15, vec![(1, 1), (5, 10)]),
        have(8, other, 9, vec![(0, 9)]),
        Command::Cancel(StateCancelParams { object: 9 }),
    ].iter().map(|command| sender.answer(command)).collect();
    let hashes: Vec<u8> = (0..3).flat_map(|i| leaf(sender.chunk(i).unwrap())).collect();
    assert_eq!(replies, [
        Answer::Reply(Notify::Hashes(StateHashes { object: 1, level: 1, index: 0, hashes })),
        Answer::Reply(sender.announce(2)),
        Answer::Reply(sender.announce(3)),
        Answer::Stream(vec![(0, 1), (2, 1)]),
        Answer::Stream(vec![]),
        Answer::Stream(vec![(0, 3)]),
        Answer::Stream(vec![(0, 1), (2, 1)]),
        Answer::Reply(sender.announce(8)),
        Answer::Stream(vec![]),
    ]);
    assert_eq!(sender.announce(4), Notify::Root(StateRoot { object: 4, version: 1, count: 3, root: sender.root().to_vec() }));
    assert_eq!(state(&[]).announce(4), Notify::Root(StateRoot { object: 4, version: 1, count: 0, root: State::default().root().to_vec() }));
}

/// A push (the root and the chunks `set` names, or a fresh replica's every chunk, in any order: the root may come
/// last) completes a replica that held the state before without a chunk asked again, also when the driver walks during
/// it (each hash reply coming later among the chunks); `apply` says so once, for the new version.
#[test]
fn push() {
    for seed in 0..200 {
        let mut rng = Rng(seed);
        let old = content(&mut rng);
        let mut sender = state(&old);
        let (mut replica, runs) = if rng.chance(50) {
            let mut replica = Replica::default();
            sync(&mut replica, &sender);
            (replica, sender.set(&edit(&mut rng, old)))
        } else {
            (Replica::default(), vec![(0, sender.len() as u64)])
        };
        let expected = usize::from(replica.state().is_none_or(|held| held.version() != sender.version()));
        let mut push = sender.push(OBJECT, &runs);
        rng.shuffle(&mut push);
        let mut completed = 0;
        for at in 0.. {
            let Some(notify) = push.get(at).cloned() else { break };
            completed += usize::from(replica.apply(notify));
            if let Some(command) = replica.ask(OBJECT).filter(|_| rng.chance(30)) {
                let Answer::Reply(reply) = sender.answer(&command) else { panic!("a get_hashes gets a reply") };
                push.insert(at + 1 + rng.below(push.len() - at), reply);
            }
        }
        for _ in 0..8 {
            let Some(command) = replica.ask(OBJECT) else { break };
            let Answer::Reply(reply) = sender.answer(&command) else { panic!("a get_hashes gets a reply") };
            completed += usize::from(replica.apply(reply));
        }
        assert_eq!((completed, replica.state()), (expected, Some(&sender)), "seed {seed}");
    }
}

/// Opening a state takes one round trip: a fresh replica, or one from a cached state (its chunks are candidates), is not
/// the sender's yet and asks nothing but its have/need set, which the sender answers with its root and every chunk the
/// set lacks (none: the root alone).
#[test]
fn open() {
    for seed in 0..100 {
        let mut rng = Rng(seed);
        let bytes = content(&mut rng);
        let sender = state(&bytes);
        let cached = rng.chance(50);
        let mut replica = if cached { Replica::from(sender.clone()) } else { Replica::default() };
        let before = (replica.state().cloned(), replica.ask(OBJECT));
        let mut down = Vec::new();
        let sent = serve(&sender, false, vec![replica.have(OBJECT)], &mut BTreeSet::new(), &mut down);
        for notify in down { replica.apply(notify); }
        let expected: Vec<usize> = if cached { vec![] } else { (0..sender.len()).collect() };
        assert_eq!((before, sent, replica.state()), ((None, None), expected, Some(&sender)), "seed {seed}");
    }
}

/// A sender without the state says it is gone, at a version of its own: the replica holds nothing and asks nothing. A
/// gone older than what it holds, or a root older than the gone, changes nothing; a newer root syncs it again, from the
/// chunks it held.
#[test]
fn gone() {
    let bytes = Rng(7).bytes(3 * CHUNK);
    let old = state(&bytes);
    let mut replica = Replica::default();
    sync(&mut replica, &old);
    replica.apply(Notify::Gone(StateGone { object: OBJECT, version: 0 }));
    let kept = replica.state().cloned();
    replica.apply(Notify::Gone(StateGone { object: OBJECT, version: 3 }));
    let gone = (replica.state().cloned(), replica.ask(OBJECT), replica.gone());
    replica.apply(old.announce(OBJECT));
    let late = (replica.state().cloned(), replica.gone());
    let mut changed = bytes.clone();
    changed[CHUNK] ^= 1;
    let back = State::new(4, &changed);
    let sent = sync(&mut replica, &back);
    assert_eq!((kept, gone, late), (Some(old), (None, None, true), (None, true)));
    assert_eq!((sent, replica.state(), replica.gone()), (vec![1], Some(&back), false));
}

/// A root no state of that count has (a broken peer) leaves a replica asking for the top node, never crashing; a reply
/// that is not whole hashes changes nothing.
#[test]
fn impossible_root() {
    let asked: Vec<(Option<Command>, Option<Command>)> = (0..4).map(|count| {
        let mut replica = Replica::default();
        replica.apply(Notify::Root(StateRoot { object: OBJECT, version: 1, count, root: leaf(b"no such state").to_vec() }));
        for index in 0..count { replica.apply(Notify::Chunk(StateChunk { object: OBJECT, index, data: vec![0; CHUNK] })); }
        let first = replica.ask(OBJECT);
        replica.apply(Notify::Hashes(StateHashes { object: OBJECT, level: 1, index: 0, hashes: vec![0; 12] }));
        (first, replica.ask(OBJECT))
    }).collect();
    let top = Some(Command::GetHashes(StateGetHashesParams { object: OBJECT, root: leaf(b"no such state").to_vec(), level: 1, index: 0 }));
    assert_eq!(asked, vec![(top.clone(), top); 4]);
}

/// A root's count past the store's `MAX_CHUNKS` and chunks past `MAX_CHUNKS` or `CHUNK` bytes fail the replica up front;
/// within `MAX_CHUNKS`, a root costs nothing until its chunks arrive and holds/acks only what arrived.
#[test]
fn lazy() {
    let root = |count, root: Vec<u8>| Notify::Root(StateRoot { object: OBJECT, version: 1, count, root });
    let have = |root: Vec<u8>, count, held| Command::Have(StateHaveParams { object: OBJECT, root, count, held });
    for bad in [
        root(u64::MAX, vec![1; 8]),
        Notify::Chunk(StateChunk { object: OBJECT, index: u64::MAX - 1, data: vec![1] }),
        Notify::Chunk(StateChunk { object: OBJECT, index: 0, data: vec![0; CHUNK + 1] }),
    ] {
        let mut rejected = Replica::default();
        assert!(!rejected.apply(bad));
        assert!(rejected.failed().is_some());
        assert_eq!((rejected.progress(), rejected.have(OBJECT)), ((0, 0), have(vec![], 0, vec![])));
    }
    let mut replica = Replica::default();
    replica.apply(root(3, vec![1; 7]));
    let short = (replica.progress(), replica.have(OBJECT));
    let max = <Vec<Vec<u8>> as Store>::MAX_CHUNKS as u64;
    replica.apply(root(max, vec![1; 8]));
    for index in [9, 0, max - 1, 10, 1] { replica.apply(Notify::Chunk(StateChunk { object: OBJECT, index, data: vec![index as u8; CHUNK] })); }
    let held = vec![(0, 2), (9, 2), (max - 1, 1)];
    let root = Tree::new(vec![leaf(&[0; CHUNK]), leaf(&[1; CHUNK])]).root().to_vec();
    assert_eq!((short, replica.progress(), replica.have(OBJECT), replica.ask(OBJECT)), (((0, 0), have(vec![], 0, vec![])), (5, max as usize), have(root, max, held), None));
}

/// What a send gives, unasked. Ask: a first value whole, the same again nothing, a changed one its root and the chunk
/// that changed, a shorter one with nothing else changed its root alone. Replace: each time a new version, its root and
/// every chunk.
#[test]
fn sends() {
    let first = Rng(3).bytes(3 * CHUNK + 5);
    let mut changed = first.clone();
    changed[CHUNK + 1] ^= 1;
    let shorter = &changed[..2 * CHUNK];
    let all = |state: State| state.push(OBJECT, &vec![(0, state.len() as u64)]);
    let ask = [all(State::new(1, &first)), vec![], State::new(2, &changed).push(OBJECT, &vec![(1, 1)]), State::new(3, shorter).push(OBJECT, &vec![])];
    let replace = [all(State::new(1, &first)), all(State::new(2, &first)), all(State::new(3, &changed)), all(State::new(4, shorter))];
    for (recovery, expected) in [(Recovery::Ask, ask), (Recovery::Replace, replace)] {
        let mut sender = State::default();
        let got = [&first[..], &first, &changed, shorter].map(|value| sender.send(OBJECT, value, recovery));
        assert_eq!(got, expected, "{recovery:?}");
    }
}

#[test]
fn parked_coalesces_runs_caps_disjoint_gaps_and_tracks_progress_in_o1() {
    let mut parked = Parked::default();
    for i in 1..10_000 {
        assert!(parked.insert(i));
    }
    assert_eq!(parked.intervals(), 1);
    assert_eq!(parked.count_in(0..10_000), 9_999);
    assert_eq!(parked.last(), Some(9_999));
    // Splitting off trims in O(log R) without iterating elements.
    parked.split_off(500);
    assert_eq!(parked.intervals(), 1);
    assert_eq!(parked.count_in(0..10_000), 499);
    assert_eq!(parked.last(), Some(499));
    // Removing from the middle splits one interval into two; reinserting merges them back.
    assert!(parked.remove(250));
    assert_eq!(parked.intervals(), 2);
    assert!(!parked.contains(250));
    assert!(!parked.would_add_interval(250));
    assert!(parked.insert(250));
    assert_eq!(parked.intervals(), 1);
}
