use crate::hash::{Hash, leaf};
use messages::api::StateHaveParams;
use crate::link::{Link, Rng, spoil};
use crate::table::{Change, Table};
use crate::*;
use std::collections::{BTreeMap, BTreeSet};

/// The listing's own key; the states it names are keyed below it.
const TOP: u8 = u8::MAX;

/// A test listing: each named state as its key byte and root.
fn names(state: &State) -> Option<Vec<(u8, Hash)>> {
    let bytes = state.bytes();
    (bytes.len() % 9 == 0).then(|| bytes.chunks(9).map(|c| (c[0], c[1..].try_into().unwrap())).collect())
}

/// The listing names its states by root; the others name nothing.
fn children(key: &u8, state: &State) -> Vec<(u8, Option<Hash>)> {
    if *key != TOP { return Vec::new() }
    names(state).unwrap_or_default().into_iter().map(|(key, root)| (key, Some(root))).collect()
}

/// The listing and the states it names, in its order, once each is complete with the root it names.
fn read(table: &Table<u8>) -> Option<(State, Vec<State>)> {
    let top = table.state(&TOP)?;
    let states = names(top)?.into_iter().map(|(key, root)| table.state(&key).filter(|state| state.root() == root).cloned());
    Some((top.clone(), states.collect::<Option<_>>()?))
}

/// A sender of a listing and the states it names. Each change edits, adds or removes a named state (one added again
/// takes its version from the sender's counter of changes, so it keeps growing), then sets the listing; `history` holds
/// every snapshot (the listing and its named states in its order). `objects`: what the receiver opened, by id.
#[derive(Default)]
struct Sender { top: State, children: BTreeMap<u8, State>, history: Vec<(State, Vec<State>)>, clock: u64, objects: BTreeMap<u32, u8> }

impl Sender {
    fn change(&mut self, rng: &mut Rng) -> Vec<(u8, Runs)> {
        let key = rng.below(6) as u8;
        let len = rng.below(4 * CHUNK);
        let (mut changed, bytes) = (Vec::new(), rng.bytes(len));
        self.clock += 1;
        match self.children.get_mut(&key) {
            Some(_) if rng.chance(20) => drop(self.children.remove(&key)),
            Some(state) => changed.push((key, state.set(&bytes))),
            None => {
                let state = State::new(self.clock, &bytes);
                changed.push((key, vec![(0, state.len() as u64)]));
                self.children.insert(key, state);
            }
        }
        changed.push((TOP, self.list()));
        changed
    }

    /// Sets the listing to name the states it has.
    fn list(&mut self) -> Runs {
        let listing: Vec<u8> = self.children.iter().flat_map(|(key, state)| [*key].into_iter().chain(state.root())).collect();
        let changed = self.top.set(&listing);
        self.history.push((self.top.clone(), self.children.values().cloned().collect()));
        changed
    }

    fn state(&self, key: u8) -> Option<&State> { if key == TOP { Some(&self.top) } else { self.children.get(&key) } }

    /// The receiver's opens and closes, as calls: each arrives, in order. Returns the keys opened (a part's open sends
    /// the state's root).
    fn calls(&mut self, changes: Vec<Change<u8>>) -> Vec<u8> {
        let mut opened = Vec::new();
        for change in changes {
            match change {
                Change::Open(id, key) => { self.objects.insert(id, key); opened.push(key) }
                Change::Close(id) => drop(self.objects.remove(&id)),
            }
        }
        opened
    }

    /// Answers what came, as each state's `Resend` says (nothing for a state it lacks), then, for each state open,
    /// sends its queued chunks after its root, or its root alone if `announce` names it or it is due again.
    fn serve(&self, announce: impl IntoIterator<Item = u8>, commands: Vec<Command>, queue: &mut BTreeMap<u8, BTreeSet<usize>>, resends: &mut BTreeMap<u8, Resend>, now: u64) -> Vec<Notify> {
        let mut out = Vec::new();
        let announce: BTreeSet<u8> = announce.into_iter().collect();
        for command in commands {
            let Some((&key, state)) = self.objects.get_key_value(&command.object()).and_then(|(_, key)| Some((key, self.state(*key)?))) else { continue };
            if !resend(resends, key).heard(&command, now) { continue }
            match state.answer(&command) {
                Answer::Reply(notify) => { resend(resends, key).sent(&notify, now); out.push(notify) }
                Answer::Stream(runs) => drop(queue.insert(key, positions(&runs).collect())),
            }
        }
        let queue = std::mem::take(queue);
        for (&id, &key) in &self.objects {
            let Some(state) = self.state(key) else { continue };
            let sent = match queue.get(&key) {
                Some(queued) if !queued.is_empty() => state.push(id, &runs(queued.iter().copied())),
                _ if announce.contains(&key) || resend(resends, key).poll(now) => vec![state.announce(id)],
                _ => continue,
            };
            for notify in &sent { resend(resends, key).sent(notify, now) }
            out.extend(sent);
        }
        out
    }
}

/// A state's `Resend`, its link measuring a round trip of a few rounds.
fn resend(resends: &mut BTreeMap<u8, Resend>, key: u8) -> &mut Resend {
    resends.entry(key).or_insert_with(|| { let mut resend = Resend::default(); resend.rto = Some(300); resend })
}

/// A listing and the states it names, changing during the first rounds (each change announced, its chunks pushed or
/// not) over clean and lossy links; the receiver only replies (`reply`), each sender resends its root until acknowledged:
/// every snapshot the receiver reads is one the sender had, never older than the one before, and it ends reading the
/// sender's last, asking nothing.
#[test]
fn converges() {
    for seed in 0..120 {
        let mut rng = Rng(seed);
        let link = [Link { loss: 0, double: 0, delay: 0, spoil: 0 }, Link { loss: 20, double: 10, delay: 10, spoil: 5 }, Link { loss: 50, double: 30, delay: 30, spoil: 20 }][seed as usize % 3];
        let (mut sender, mut table, mut shown) = (Sender::default(), Table::new(children), 0);
        sender.change(&mut rng);
        let mut calls = table.open(TOP, State::default(), None);
        let (mut queue, mut resends, mut up, mut late_up, mut late_down) = (BTreeMap::new(), BTreeMap::new(), Vec::new(), Vec::new(), Vec::new());
        for round in 0..3000 {
            let mut announce = BTreeSet::new();
            if round < 30 && rng.chance(20) {
                for (key, runs) in sender.change(&mut rng) {
                    announce.insert(key);
                    if rng.chance(50) { queue.entry(key).or_insert_with(BTreeSet::new).extend(positions(&runs)) }
                }
            }
            announce.extend(sender.calls(std::mem::take(&mut calls)));
            let down = sender.serve(announce, link.carry(&mut rng, std::mem::take(&mut up), &mut late_up, |_, _| {}), &mut queue, &mut resends, round * 100);
            for notify in link.carry(&mut rng, down, &mut late_down, spoil) {
                calls.extend(table.apply(notify));
                let Some(read) = read(&table) else { continue };
                let found = sender.history[shown..].iter().position(|had| *had == read);
                shown += found.unwrap_or_else(|| panic!("seed {seed}: a snapshot the sender never had, or older"));
            }
            up.extend(table.reply());
        }
        assert_eq!((read(&table).as_ref(), table.ask()), (sender.history.last(), vec![]), "seed {seed}");
    }
}

/// Rounds of a second each over a clean link, from `now`: the receiver opens what is new (`ask`) and replies, the sender
/// answers and resends what no have-set acknowledged.
fn answers(sender: &mut Sender, table: &mut Table<u8>, mut calls: Vec<Change<u8>>, resends: &mut BTreeMap<u8, Resend>, now: u64) {
    for round in 0..10 {
        let opened = !calls.is_empty();
        sender.calls(std::mem::take(&mut calls));
        let up = if opened { table.ask() } else { table.reply() };
        for notify in sender.serve([], up, &mut BTreeMap::new(), resends, now + round * 1000) { calls.extend(table.apply(notify)) }
    }
}

/// A named state changed and only its own push came (the listing's was lost whole): the listing's sender, with no ack
/// for its newest root, sends it again, so the receiver reads the newest snapshot without asking on its own.
#[test]
fn stale() {
    let (mut sender, mut table, mut resends) = (Sender::default(), Table::new(children), BTreeMap::new());
    let mut rng = Rng(3);
    for _ in 0..4 { sender.change(&mut rng); }
    let calls = table.open(TOP, State::default(), None);
    answers(&mut sender, &mut table, calls, &mut resends, 0);
    let first = read(&table);
    let (key, state) = sender.children.iter_mut().next().unwrap();
    let (key, runs) = (*key, state.set(&Rng(4).bytes(CHUNK + 1)));
    sender.list();
    let id = sender.objects.iter().find(|(_, open)| **open == key).map(|(id, _)| *id).unwrap();
    let top = sender.objects.iter().find(|(_, open)| **open == TOP).map(|(id, _)| *id).unwrap();
    resends.get_mut(&TOP).unwrap().sent(&sender.top.announce(top), 10_000);
    let pushed: Vec<Change<u8>> = sender.children[&key].push(id, &runs).into_iter().flat_map(|notify| table.apply(notify)).collect();
    answers(&mut sender, &mut table, pushed, &mut resends, 10_000);
    let n = sender.history.len();
    assert_eq!((first.as_ref(), read(&table).as_ref()), (sender.history.get(n - 2), sender.history.last()));
}

/// Ids, and what values open: the next free id past the last given (a closed one comes back only after all others
/// did, so a late notification for it finds nothing); a value that stops naming a key closes it and everything it
/// opened, in key order, while a key the caller opened stays; a new key keeps its id, closes what the old one's value
/// opened and opens what the new one's names. `ask` names the states not complete, each with the have-set that opens it
/// (one with no root of the sender's names none); a complete one, also opened again at another root, sends nothing.
#[test]
fn opens() {
    // Each key's value names the keys that are its bytes.
    fn named(_: &u8, state: &State) -> Vec<(u8, Option<Hash>)> { state.bytes().into_iter().map(|key| (key, None)).collect() }
    let mut table = Table::new(named);
    let mut version = 0;
    let mut set = |table: &mut Table<u8>, object: u32, value: &[u8]| -> Vec<Change<u8>> {
        version += 1;
        let state = State::new(version, value);
        state.push(object, &vec![(0, state.len() as u64)]).into_iter().flat_map(|notify| table.apply(notify)).collect()
    };
    let steps = [
        table.open(1, State::default(), None),
        table.open(2, State::default(), None),
        table.close(&1),
        table.open(3, State::default(), None),
        set(&mut table, 1, &[5, 4]),
        table.open(5, State::default(), None),
        set(&mut table, 4, &[7, 6]),
        table.rekey(&2, 9),
        set(&mut table, 4, &[8]),
        set(&mut table, 1, &[]),
    ];
    use Change::{Close, Open};
    assert_eq!(steps, [
        vec![Open(0, 1)],
        vec![Open(1, 2)],
        vec![Close(0)],
        vec![Open(2, 3)],
        vec![Open(3, 5), Open(4, 4)],
        vec![],
        vec![Open(5, 7), Open(6, 6)],
        vec![Open(1, 9), Close(4), Close(6), Close(5), Open(7, 4)],
        vec![],
        vec![Close(7)],
    ]);
    assert_eq!(table.iter().map(|(id, key, _)| (id, *key)).collect::<Vec<_>>(), [(2, 3), (3, 5), (1, 9)]);
    // Key 3 (id 2) complete; key 5 (id 3) never had a value.
    let have = |object| Command::Have(StateHaveParams { object, root: vec![], count: 0, held: vec![] });
    let settled = (set(&mut table, 2, &[]), table.ask());
    let reopened = (table.open(3, State::default(), Some(leaf(b"another root"))), table.ask());
    assert_eq!((settled, reopened), ((vec![], vec![have(3)]), (vec![], vec![have(3)])));
}
