use crate::*;
use messages::api::FilesEntry;
use messages::wire;
use state::link::{Link, Rng, spoil};
use state::{Answer, CHUNK, Command, Notify, Object, Resend, Table, cut, positions, runs};
use std::collections::{BTreeMap, BTreeSet};

fn fixture(name: &str) -> String { format!("{}/fixtures/{name}", env!("CARGO_MANIFEST_DIR")) }

/// One directory at one commit (fixtures/make.py): every entry below it by path, with its blob.
fn entries(set: &str, commit: &str) -> BTreeMap<Path, (FilesEntry, String)> {
    let text = std::fs::read_to_string(fixture(&format!("{set}/{commit}.tsv"))).unwrap();
    text.lines().map(|line| {
        let [kind, size, modified, blob, path] = line.split('\t').collect::<Vec<_>>()[..] else { panic!("fixture line {line:?}") };
        let kind = match kind { "f" => FilesKind::FILE, "d" => FilesKind::DIRECTORY, _ => FilesKind::SYMLINK };
        let path: Path = path.split('/').map(|name| name.as_bytes().to_vec()).collect();
        let entry = FilesEntry { name: path.last().unwrap().clone(), kind, size: size.parse().unwrap(), modified: modified.parse().unwrap(), ..Default::default() };
        (path, (entry, blob.to_string()))
    }).collect()
}

/// The tree at a commit: each directory's listing (the root's too), and each file's bytes.
fn tree(commit: &str) -> (BTreeMap<Path, FilesListing>, BTreeMap<Path, Vec<u8>>) {
    let all = entries("tree", commit);
    let mut listings = BTreeMap::from([(Path::new(), FilesListing::default())]);
    listings.extend(all.iter().filter(|(_, (entry, _))| entry.kind == FilesKind::DIRECTORY).map(|(path, _)| (path.clone(), FilesListing::default())));
    // In path order: each directory's entries in name order.
    for (path, (entry, _)) in &all { listings.get_mut(&path[..path.len() - 1]).unwrap().entries.push(entry.clone()); }
    let files = all.iter().filter(|(_, (entry, _))| entry.kind != FilesKind::DIRECTORY);
    (listings, files.map(|(path, (_, blob))| (path.clone(), std::fs::read(fixture(&format!("tree/blobs/{blob}"))).unwrap())).collect())
}

/// What a host serves for the tree at a commit.
fn snapshot(commit: &str) -> BTreeMap<Path, Vec<u8>> {
    let (listings, files) = tree(commit);
    listings.iter().map(|(path, listing)| (path.clone(), encode(listing))).chain(files).collect()
}

/// The listing fixture's directory at a commit.
fn listing(commit: &str) -> FilesListing { FilesListing { entries: entries("listing", commit).into_values().map(|(entry, _)| entry).collect(), ..Default::default() } }

const COMMITS: [&str; 3] = ["ebe7d2c", "3e05edc", "8d60e34"];

/// A sender over snapshots. Each path keeps its state across snapshots, so its version only grows (a path gone and
/// back included); it serves the paths the current snapshot has under the object ids the receiver opened them with,
/// announces changes and streams what is queued, resending roots until acknowledged.
#[derive(Default)]
struct Host { states: BTreeMap<Path, State>, live: BTreeSet<Path>, history: BTreeMap<Path, Vec<State>>, paths: BTreeMap<Vec<u8>, Path>, objects: BTreeMap<u32, Path>, queue: BTreeMap<u32, BTreeSet<usize>>, resend: BTreeMap<u32, Resend>, now: u64 }

impl Host {
    /// Moves to `snapshot`; pushes each open path's changed chunks or not.
    fn set(&mut self, snapshot: BTreeMap<Path, Vec<u8>>, push: bool) {
        let before = std::mem::replace(&mut self.live, snapshot.keys().cloned().collect());
        for (path, bytes) in snapshot {
            let state = self.states.entry(path.clone()).or_default();
            let version = state.version();
            let changed = state.set(&bytes);
            self.history.entry(path.clone()).or_default().push(state.clone());
            self.paths.insert(wire(&path), path.clone());
            let open = self.objects.iter().filter(|(_, open)| **open == path).map(|(object, _)| *object);
            if state.version() != version || !before.contains(&path) {
                for object in open.collect::<Vec<_>>() {
                    let queued = self.queue.entry(object).or_default();
                    if push { queued.extend(positions(&changed)) }
                }
            }
        }
    }

    /// The files commands, as calls: each arrives, in order.
    fn files(&mut self, commands: Commands) {
        for command in commands {
            match command {
                Files::Open(open) => {
                    self.objects.insert(open.object, self.paths[&open.path].clone());
                    self.queue.insert(open.object, BTreeSet::new());
                    self.resend.insert(open.object, Resend::default());
                }
                Files::Close(close) => drop((self.objects.remove(&close.object), self.queue.remove(&close.object), self.resend.remove(&close.object))),
                other => panic!("the tree sends only opens and closes: {other:?}"),
            }
        }
    }

    /// The live state an object names.
    fn state(&self, object: u32) -> Option<&State> { self.objects.get(&object).filter(|path| self.live.contains(*path)).map(|path| &self.states[path]) }

    fn serve(&mut self, commands: Vec<Command>) -> Vec<Notify> {
        self.now = self.resend.values().filter_map(Resend::deadline).min().unwrap_or(self.now).max(self.now + 1_000);
        let mut out = Vec::new();
        for command in commands {
            if !self.resend.entry(command.object()).or_default().heard(&command, self.now) { continue }
            match self.state(command.object()).map(|state| state.answer(&command)) {
                Some(Answer::Reply(notify)) => out.push(notify),
                Some(Answer::Stream(runs)) if !runs.is_empty() => drop(self.queue.insert(command.object(), positions(&runs).collect())),
                Some(Answer::Stream(_)) => {},
                None => {}
            }
        }
        let queue = std::mem::take(&mut self.queue);
        for &object in self.objects.keys() {
            let again = self.resend.entry(object).or_default().poll(self.now);
            let Some(state) = self.state(object) else { continue };
            if let Some(queued) = queue.get(&object) { out.extend(state.push(object, &runs(queued.iter().copied()))); }
            else if again { out.push(state.announce(object)); }
        }
        for piece in &out { self.resend.entry(piece.object()).or_default().sent(piece, self.now); }
        out
    }
}

/// The receiving side: the connection's table with files' children.
fn table() -> Table<Key> { Table::new(children) }

/// The files commands for what the table opened and closed.
fn files(changes: Vec<state::Change<Key>>) -> Commands { changes.into_iter().map(command).collect() }

/// What the receiver holds, path by path, against what the host serves.
fn held(table: &Table<Key>) -> BTreeMap<&Path, Option<&State>> { table.iter().map(|(_, (path, _), replica)| (path, replica.state())).collect() }
fn served(host: &Host) -> BTreeMap<&Path, Option<&State>> { host.live.iter().map(|path| (path, Some(&host.states[path]))).collect() }

/// A tree synced recursively over a link that loses, doubles, reorders and spoils, the host moving between real
/// commits (adding a directory, removing files, re-adding them, editing others) during the first rounds and pushing its
/// changed chunks or not: the receiver ends holding exactly the host's tree, every state it holds on the way is one the
/// sender had for that path, and progress counts every chunk of it.
#[test]
fn converges() {
    for seed in 0..60 {
        let mut rng = Rng(seed);
        let link = [Link { loss: 0, double: 0, delay: 0, spoil: 0 }, Link { loss: 20, double: 10, delay: 10, spoil: 5 }, Link { loss: 50, double: 30, delay: 30, spoil: 20 }][seed as usize % 3];
        let mut host = Host::default();
        host.set(snapshot(COMMITS[rng.below(3)]), false);
        let mut tree = table();
        let mut calls = files(tree.open((Path::new(), true), State::default(), None));
        let (mut up, mut down, mut late_down) = (Vec::new(), Vec::new(), Vec::new());
        for round in 0..400 {
            if round < 40 && rng.chance(10) {
                let push = rng.chance(50);
                host.set(snapshot(COMMITS[rng.below(3)]), push);
            }
            host.files(std::mem::take(&mut calls));
            // The protocol's command stream delivers once, in order; notifications may be lost or reordered.
            down.extend(host.serve(std::mem::take(&mut up)));
            for notify in link.carry(&mut rng, std::mem::take(&mut down), &mut late_down, spoil) {
                let key = tree.key(notify.object()).cloned();
                calls.extend(files(tree.apply(notify)));
                if let Some(key) = key && let Some(state) = tree.state(&key) { assert!(host.history[&key.0].contains(state), "seed {seed}: {key:?} holds a state the sender never had") }
            }
            up.extend(tree.reply());
        }
        assert_eq!(held(&tree), served(&host), "seed {seed}");
        let total = host.live.iter().map(|path| host.states[path].len()).sum();
        let progress = tree.iter().map(|(_, _, replica)| replica.progress()).fold((0, 0), |(held, all), (h, a)| (held + h, all + a));
        assert_eq!(progress, (total, total), "seed {seed}");
    }
}

/// Rounds over a clean link until nothing moves; returns the chunks sent for each path.
fn sync(host: &mut Host, tree: &mut Table<Key>, mut calls: Commands) -> BTreeMap<Path, Vec<usize>> {
    let (mut sent, mut up) = (BTreeMap::<Path, Vec<usize>>::new(), Vec::new());
    for _ in 0..50 {
        host.files(std::mem::take(&mut calls));
        for notify in host.serve(std::mem::take(&mut up)) {
            if let Notify::Chunk(chunk) = &notify { sent.entry(host.objects[&chunk.object].clone()).or_default().push(chunk.index as usize) }
            calls.extend(files(tree.apply(notify)));
        }
        up.extend(tree.reply());
    }
    sent.values_mut().for_each(|indices| indices.sort_unstable());
    sent
}

/// Over a clean link, a receiver holding the tree at one commit, the host moving to another: each path still there
/// gets exactly its chunks that differ, each once, a new path all of its chunks, a removed one nothing; the receiver
/// ends holding exactly the host's tree. (Fixed cuts: an edit that shifts bytes moves every chunk after it.) Then the
/// root, no longer deep, closes everything under it.
#[test]
fn changes() {
    for (from, to) in [(0, 1), (1, 2), (2, 0), (0, 2), (1, 0), (2, 1)] {
        let (old, new) = (snapshot(COMMITS[from]), snapshot(COMMITS[to]));
        let (mut host, mut tree) = (Host::default(), table());
        host.set(old.clone(), false);
        let calls = files(tree.open((Path::new(), true), State::default(), None));
        sync(&mut host, &mut tree, calls);
        host.set(new.clone(), false);
        let sent = sync(&mut host, &mut tree, Vec::new());
        let expected: BTreeMap<Path, Vec<usize>> = new.iter().map(|(path, bytes)| {
            let before: Vec<&[u8]> = old.get(path).map_or(Vec::new(), |bytes| cut(bytes).collect());
            (path.clone(), cut(bytes).enumerate().filter(|(i, chunk)| before.get(*i) != Some(chunk)).map(|(i, _)| i).collect::<Vec<_>>())
        }).filter(|(_, indices)| !indices.is_empty()).collect();
        assert_eq!(sent, expected, "{} -> {}", COMMITS[from], COMMITS[to]);
        assert_eq!(held(&tree), served(&host), "{} -> {}", COMMITS[from], COMMITS[to]);
        // Deep off (its id opened again so): everything open under it closes (in path order), its listing stays.
        let root = Path::new();
        let reopen = Files::Open(FilesOpenParams { object: tree.iter().next().unwrap().0, path: b"/".to_vec(), deep: false });
        let closes = tree.iter().filter(|(_, (path, _), _)| !path.is_empty()).map(|(object, ..)| Files::Close(FilesCloseParams { object }));
        let expected: Commands = std::iter::once(reopen).chain(closes).collect();
        let off = files(tree.rekey(&(root.clone(), true), (root.clone(), false)));
        assert_eq!((off, held(&tree)), (expected, BTreeMap::from([(&root, Some(&host.states[&root]))])));
    }
}

/// Opens go out with the next free object id and the path as the wire has it; a path opened below a new one that is
/// not deep stays open.
#[test]
fn opens() {
    let mut tree = table();
    let file = vec![b"views.rs".to_vec()];
    let outs = [files(tree.open((file.clone(), false), State::default(), None)), files(tree.open((Path::new(), false), State::default(), None))];
    let open = |object, path: &[u8]| vec![Files::Open(FilesOpenParams { object, path: path.to_vec(), deep: false })];
    assert_eq!((outs, tree.iter().map(|(_, (path, _), _)| path.clone()).collect::<Vec<_>>()), ([open(0, b"/views.rs"), open(1, b"/")], vec![Path::new(), file]));
}

/// Past 65,536 paths open on one connection (a deep folder's states), each still opens under an id of its own.
#[test]
fn many() {
    let mut tree = table();
    let n = u32::from(u16::MAX) + 2;
    let opened: BTreeSet<u32> = (0..n).flat_map(|i| files(tree.open((vec![i.to_string().into_bytes()], false), State::default(), None))).map(|open| match open {
        Files::Open(open) => open.object,
        other => panic!("an open sends only its open: {other:?}"),
    }).collect();
    assert_eq!(opened, (0..n).collect());
}

/// A real listing refreshed after 12 of its 145 files were edited (2359c74 -> b329cbc): exactly the chunks that hold
/// the edited entries travel, and the receiver holds the new listing.
#[test]
fn refresh() {
    let (old, new) = (listing("2359c74"), listing("b329cbc"));
    // Each entry's bytes: its own encoding past a one-entry listing's count.
    let sizes = new.entries.iter().map(|entry| encode(&FilesListing { entries: vec![entry.clone()], ..Default::default() }).len() - 2);
    let mut count = Vec::new();
    wire::varint(&mut count, new.entries.len() as u64);
    let mut at = count.len();
    let mut expected = BTreeSet::new();
    for (entry, size) in new.entries.iter().zip(sizes) {
        if !old.entries.contains(entry) { expected.extend(at / CHUNK..=(at + size - 1) / CHUNK) }
        at += size;
    }
    let path = vec![b"DispatchTests".to_vec()];
    let mut host = Host::default();
    host.set(BTreeMap::from([(path.clone(), encode(&old))]), false);
    let mut tree = table();
    let calls = files(tree.open((path.clone(), false), State::default(), None));
    sync(&mut host, &mut tree, calls);
    host.set(BTreeMap::from([(path.clone(), encode(&new))]), false);
    let sent = sync(&mut host, &mut tree, Vec::new());
    assert_eq!((sent, tree.state(&(path.clone(), false)).map(|state| decode(&state.bytes()))), (BTreeMap::from([(path, expected.into_iter().collect())]), Some(Some(new))));
}

/// Entries as a writer writes them, in the order given, with `newer` appended to each entry and after them all.
fn write(entries: &[FilesEntry], newer: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    wire::varint(&mut out, entries.len() as u64);
    for entry in entries {
        wire::sized(&mut out, |out| {
            wire::bytes(out, &entry.name);
            wire::varint(out, entry.kind.number().into());
            wire::varint(out, entry.size);
            wire::signed(out, entry.modified);
            out.extend([0, 0]); // no symlink target or observed identity in these historical snapshots
            out.extend(newer);
        });
    }
    out.push(0); // no observed directory identity
    out.extend(newer);
    out
}

/// Every real listing decodes from its bytes to exactly itself, no shorter prefix of them decodes (but the empty one:
/// a message with no fields, so no entries), and fields a newer writer appends are skipped; bytes no listing encodes to
/// (names out of order, twice, or not one path component) read as malformed, and a kind a newer writer added as its
/// number.
#[test]
fn format() {
    let listings = COMMITS.iter().flat_map(|commit| tree(commit).0.into_values());
    let listings: Vec<FilesListing> = listings.chain(["2359c74", "b329cbc"].map(listing)).collect();
    for listing in &listings {
        let bytes = encode(listing);
        let decoded: Vec<Option<FilesListing>> = (0..=bytes.len()).map(|n| decode(&bytes[..n])).collect();
        let mut expected = vec![Some(FilesListing::default())];
        expected.extend(vec![None; bytes.len() - 1]);
        expected.push(Some(listing.clone()));
        expected[bytes.len() - 1] = Some(listing.clone()); // an older writer omits the appended identity
        assert_eq!((decoded, decode(&write(&listing.entries, &[0x7f, 1]))), (expected, Some(listing.clone())));
    }
    let entry = |name: &[u8]| FilesEntry { name: name.to_vec(), kind: FilesKind::FILE, size: 1, modified: -1, ..Default::default() };
    let bad = [vec![entry(b"b"), entry(b"a")], vec![entry(b"a"), entry(b"a")], vec![entry(b"")], vec![entry(b".")], vec![entry(b"..")], vec![entry(b"a/b")]];
    assert_eq!(bad.map(|entries| decode(&write(&entries, &[]))), [None, None, None, None, None, None]);
    let mut newer = write(&[entry(b"a")], &[]);
    newer[4] = 9;
    assert_eq!(decode(&newer), Some(FilesListing { entries: vec![FilesEntry { kind: FilesKind::from(9), ..entry(b"a") }], ..Default::default() }));
}

/// Real directory snapshots through files' own generated state messages. Loss of a complete push (no root seen),
/// loss/reordering/corruption within one, and a newer snapshot all converge using Ask without completing a value
/// the sender never had. Every wire envelope, including its outer overhead, fits one datagram.
#[test]
fn listings_over_udp() {
    use messages::api::{self, Call, Envelope, EnvelopeNotify, FilesListingUpdate, FilesListings, commands};
    use state::{Recovery, Replica};
    let object = u32::MAX;
    let values: Vec<Vec<u8>> = COMMITS.iter().map(|commit| {
        let listings = tree(commit).0.into_iter().map(|(below, listing)| FilesListingUpdate { object, below, listing, truncated: false }).collect();
        FilesListings { key: FilesOpenParams { object, path: fixture("tree").into_bytes(), deep: true }, listings }.encoded()
    }).collect();
    let link = Link { loss: 25, double: 25, delay: 25, spoil: 10 };
    for seed in 0..32 {
        let (mut rng, mut sent, mut held, mut late) = (Rng(seed), State::default(), Replica::default(), Vec::new());
        let (mut history, mut resend, mut now) = (BTreeMap::new(), Resend::default(), 0);
        for (version, bytes) in (1..).zip(&values) {
            let mut pieces = sent.send(object, bytes, Recovery::Ask);
            for piece in &pieces { resend.sent(piece, now); }
            history.insert(version, bytes.clone());
            if version == 1 { pieces.clear(); } // an entire unasked push lost is found by the sender's resend
            let mut complete = false;
            for _ in 0..400 {
                now += 1_000;
                let got = link.carry(&mut rng, pieces, &mut late, spoil);
                for piece in got {
                    let n = api::Notify::Files(carry(piece.clone()));
                    let (part, notify) = n.id();
                    let mut wire = Vec::new();
                    messages::wire::sized(&mut wire, |w| Envelope::Notify(EnvelopeNotify { route: u64::MAX, part, notify, data: n.encoded() }).write(w));
                    assert!(wire.len() + 28 <= state::DATAGRAM);
                    let mut cursor = messages::wire::Cursor::new(&wire);
                    let Some(Envelope::Notify(n)) = cursor.bytes().and_then(Envelope::decode) else { panic!("whole generated envelope") };
                    let Some(api::Notify::Files(n)) = api::Notify::read(n.part, n.notify, &n.data) else { panic!("files' notify") };
                    let decoded = carried(n).unwrap();
                    assert_eq!(decoded, piece);
                    if held.apply(decoded) {
                        let state = held.state().unwrap();
                        assert_eq!(state.bytes(), history[&state.version()]);
                        assert_eq!(FilesListings::decode(&state.bytes()).unwrap(), FilesListings::decode(&history[&state.version()]).unwrap());
                    }
                }
                pieces = held.reply(object).into_iter().flat_map(|c| {
                    let command = request(c.clone());
                    let (id, params) = match &command {
                        api::command::Files::Have(p) => (commands::FilesHave::ID, p.encoded()),
                        api::command::Files::GetHashes(p) => (commands::FilesGetHashes::ID, p.encoded()),
                        other => panic!("a replica asks with have/get_hashes: {other:?}"),
                    };
                    let Some(api::Command::Files(command)) = api::Command::read(commands::FilesOpen::PART, id, &params) else { panic!("files command") };
                    let got = requested(command).unwrap();
                    assert_eq!(got, c);
                    if !resend.heard(&got, now) { return Vec::new() }
                    match sent.answer(&got) { Answer::Reply(n) => vec![n], Answer::Stream(runs) if !runs.is_empty() => sent.push(object, &runs), Answer::Stream(_) => Vec::new() }
                }).collect();
                if resend.poll(now) { pieces.push(sent.announce(object)); }
                for piece in &pieces { resend.sent(piece, now); }
                if held.state() == Some(&sent) && resend.deadline().is_none() && pieces.is_empty() { complete = true; break; }
            }
            assert!(complete, "seed {seed}, version {version}");
            assert!(sent.send(object, bytes, Recovery::Ask).is_empty());
        }
        let gone = Notify::Gone(state::StateGone { object, version: sent.version() + 1 });
        assert_eq!(carried(carry(gone.clone())), Ok(gone));
        let cancel = Command::Cancel(state::StateCancelParams { object });
        assert_eq!(requested(request(cancel.clone())), Ok(cancel));
    }
}
