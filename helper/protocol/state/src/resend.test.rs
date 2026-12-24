use crate::hash::{self, Hash};
use crate::link::{Link, Rng, spoil};
use crate::*;

/// A round of the tests' clock (ms).
const TICK: u64 = 100;

#[test]
fn background_factor_scales_the_whole_bounded_backoff() {
    let mut sender = Sender::default();
    sender.send(0, b"state", 0);
    let mut trace = Vec::new();
    for _ in 0..8 {
        sender.resend.factor = 1;
        let normal = sender.resend.deadline().unwrap();
        sender.resend.factor = 2;
        let low = sender.resend.deadline().unwrap();
        trace.push((normal, low));
        assert!(sender.resend.poll(low));
    }
    assert_eq!(trace, vec![(1000, 2000), (4000, 6000), (10000, 14000), (22000, 30000), (46000, 62000), (94000, 126000), (186000, 246000), (306000, 366000)]);
}

/// One state's sender as a part drives it (Ask): all it sends goes through `Resend`, it answers what `Resend` says to,
/// and sends the root again when due.
#[derive(Default)]
struct Sender { state: State, resend: Resend, screen: bool }

impl Sender {
    /// A screen's sender (`Resend::screen`, `State::repair`).
    fn screen() -> Self { Self { resend: Resend::screen(), screen: true, ..Self::default() } }
    fn out(&mut self, notifies: Vec<Notify>, now: u64) -> Vec<Notify> {
        for notify in &notifies { self.resend.sent(notify, now) }
        notifies
    }
    fn send(&mut self, object: u32, bytes: &[u8], now: u64) -> Vec<Notify> {
        let notifies = self.state.send(object, bytes, Recovery::Ask);
        self.out(notifies, now)
    }
    fn heard(&mut self, command: &Command, now: u64) -> Vec<Notify> {
        if !self.resend.heard(command, now) { return Vec::new() }
        let notifies = match if self.screen { self.state.repair(command) } else { self.state.answer(command) } {
            Answer::Reply(notify) => vec![notify],
            Answer::Stream(runs) if runs.is_empty() => Vec::new(),
            Answer::Stream(runs) => self.state.push(command.object(), &runs),
        };
        self.out(notifies, now)
    }
    fn poll(&mut self, object: u32, now: u64) -> Vec<Notify> {
        if !self.resend.poll(now) { return Vec::new() }
        let root = self.state.announce(object);
        self.out(vec![root], now)
    }
}

/// A push lost whole (its root and every chunk) reaches a complete replica with no timer on its side: the sender,
/// unacknowledged, sends its root again a wait (1 s: no round trip measured) after the push; the replica's have-set for
/// it names what it holds, the root it gets back starts the walk, the walk's need set fetches the changed chunk, and
/// its ack ends it. Then nothing more goes either way.
#[test]
fn lost_whole() {
    let first = Rng(5).bytes(3 * CHUNK + 9);
    let mut changed = first.clone();
    changed[2 * CHUNK] ^= 1;
    let (mut sender, mut replica) = (Sender::default(), Replica::default());
    for notify in sender.send(0, &first, 0) { replica.apply(notify); }
    let ack = replica.reply(0).unwrap();
    let acked = (sender.heard(&ack, 0), sender.resend.deadline());
    let lost = sender.send(0, &changed, TICK).len();
    let (mut trace, mut down, mut up) = (Vec::new(), Vec::new(), Vec::new());
    for now in (2 * TICK..=60 * TICK).step_by(TICK as usize) {
        for notify in down.clone() { replica.apply(notify); }
        let replied: Vec<Command> = replica.reply(0).into_iter().collect();
        if !down.is_empty() || !replied.is_empty() { trace.push((now, std::mem::take(&mut down), replied.clone())) }
        down = up.iter().flat_map(|command| sender.heard(command, now)).collect();
        down.extend(sender.poll(0, now));
        up = replied;
    }
    let have = |root: Hash, held| Command::Have(StateHaveParams { object: 0, root: root.to_vec(), count: 4, held });
    let (old, new) = (State::new(1, &first).root(), sender.state.root());
    let hashes = (0..4).flat_map(|i| hash::leaf(sender.state.chunk(i).unwrap())).collect();
    assert_eq!((ack, acked, lost), (have(old, vec![(0, 4)]), (vec![], None), 2));
    assert_eq!(trace, vec![
        (12 * TICK, vec![sender.state.announce(0)], vec![have(old, vec![(0, 4)])]),
        (14 * TICK, vec![sender.state.announce(0)], vec![Command::GetHashes(StateGetHashesParams { object: 0, root: new.to_vec(), level: 1, index: 0 })]),
        (16 * TICK, vec![Notify::Hashes(StateHashes { object: 0, level: 1, index: 0, hashes })], vec![have(new, vec![(0, 2), (3, 1)])]),
        (18 * TICK, sender.state.push(0, &vec![(2, 1)]), vec![have(new, vec![(0, 4)])]),
    ]);
    assert_eq!((replica.state(), sender.resend.deadline()), (Some(&sender.state), None));
}

/// A push over a clean link to a replica that replies after each notification, not once per batch: the have-set its
/// root makes, while the chunks are on the way, is not answered, so each chunk travels once; the ack ends it.
#[test]
fn once() {
    let bytes = Rng(9).bytes(40 * CHUNK);
    let (mut sender, mut replica) = (Sender::default(), Replica::default());
    let mut down: std::collections::VecDeque<Notify> = sender.send(0, &bytes, 0).into();
    let mut sent = vec![0; 40];
    for now in 1..200 {
        let Some(notify) = down.pop_front() else { continue };
        if let Notify::Chunk(chunk) = &notify { sent[chunk.index as usize] += 1 }
        replica.apply(notify);
        if let Some(command) = replica.reply(0) { down.extend(sender.heard(&command, now)) }
    }
    assert_eq!((sent, replica.state(), sender.resend.deadline()), (vec![1; 40], Some(&sender.state), None));
}

/// Values of two states sent as a part reads them (each round; changing only in the first rounds) over clean and lossy
/// links (loss, doubles, holding back, reordering, flipped bits), in both modes. Ask: the receiver only replies
/// (`reply`, no timer), the sender resends its root until acknowledged. Replace: nothing goes up. Every value a
/// replica gives back is the sender's at that version, the versions grow, the last is exactly the newest value; once
/// all is acknowledged (Ask), the unchanged values send nothing in either direction.
#[test]
fn recovers() {
    for seed in 0..90 {
        let recovery = [Recovery::Ask, Recovery::Replace][seed as usize % 2];
        let link = [Link { loss: 0, double: 0, delay: 0, spoil: 0 }, Link { loss: 20, double: 10, delay: 10, spoil: 5 }, Link { loss: 40, double: 20, delay: 20, spoil: 10 }][seed as usize / 2 % 3];
        let mut rng = Rng(seed);
        let values: Vec<Vec<Vec<u8>>> = (0..2).map(|_| {
            let len = rng.below(6 * CHUNK);
            let mut value = rng.bytes(len);
            (0..6).map(|_| { value = edit(&mut rng, std::mem::take(&mut value)); value.clone() }).collect()
        }).collect();
        let screen = seed % 4 >= 2;
        let sender = || if screen { Sender::screen() } else { Sender::default() };
        let (mut senders, mut replicas) = ([sender(), sender()], [Replica::default(), Replica::default()]);
        for sender in &mut senders { sender.resend.rto = Some(3 * TICK) }
        let (mut sent, mut got): ([Vec<State>; 2], [Vec<State>; 2]) = Default::default();
        let (mut up, mut late_up, mut late_down): (Vec<Command>, _, _) = (Vec::new(), Vec::new(), Vec::new());
        let (mut quiet, mut rounds) = (0, 0);
        for round in 0..20_000 {
            let now = round * TICK;
            let mut down = Vec::new();
            for (object, values) in values.iter().enumerate() {
                let (value, sender) = (&values[(round as usize).min(values.len() - 1)], &mut senders[object]);
                if recovery == Recovery::Replace { down.extend(sender.state.send(object as u32, value, recovery)) } else { down.extend(sender.send(object as u32, value, now)) }
                if sent[object].last() != Some(&sender.state) { sent[object].push(sender.state.clone()) }
            }
            for command in link.carry(&mut rng, std::mem::take(&mut up), &mut late_up, |_, _| {}) {
                down.extend(senders[command.object() as usize].heard(&command, now));
            }
            for (object, sender) in senders.iter_mut().enumerate().filter(|_| recovery == Recovery::Ask) { down.extend(sender.poll(object as u32, now)) }
            let busy = !down.is_empty();
            for notify in link.carry(&mut rng, down, &mut late_down, spoil) {
                let object = notify.object() as usize;
                if replicas[object].apply(notify) { got[object].push(replicas[object].state().unwrap().clone()) }
            }
            for (object, replica) in replicas.iter_mut().enumerate().filter(|_| recovery == Recovery::Ask) { up.extend(replica.reply(object as u32)) }
            quiet = if busy || !up.is_empty() || !late_up.is_empty() || !late_down.is_empty() { 0 } else { quiet + 1 };
            rounds = round;
            if recovery == Recovery::Replace && round == 200 || quiet == 100 && senders.iter().all(|s| s.resend.deadline().is_none()) { break }
        }
        for object in 0..2 {
            let versions: Vec<u64> = got[object].iter().map(State::version).collect();
            assert!(versions.windows(2).all(|pair| pair[0] < pair[1]), "seed {seed}: object {object} went back: {versions:?}");
            assert!(got[object].iter().all(|state| sent[object].contains(state)), "seed {seed}: object {object}: a state never sent");
            assert_eq!(got[object].last().map(State::bytes).as_ref(), values[object].last(), "seed {seed}: object {object}");
        }
        if recovery == Recovery::Ask {
            assert_eq!((quiet, replicas[0].state(), replicas[1].state()), (100, Some(&senders[0].state), Some(&senders[1].state)), "seed {seed}: {rounds} rounds");
        }
    }
}

/// A screen whose change lost its only changed chunk, to a replica that held the screen before: the replica's have-set
/// (the round trip after the root) holds what hashes to the older screen. A screen's sender answers it at once with the
/// whole newest screen, so the replica is complete a round trip after the loss; a file's waits for its root's resend (a
/// timeout) and a walk.
#[test]
fn a_screens_lost_chunk_is_repaired_on_the_next_have_set() {
    let first = Rng(5).bytes(3 * CHUNK + 9);
    let mut changed = first.clone();
    changed[2 * CHUNK] ^= 1;
    let complete = |screen: bool| {
        let (mut sender, mut replica) = (if screen { Sender::screen() } else { Sender::default() }, Replica::default());
        (sender.resend.rto, sender.resend.rtt) = (Some(10 * TICK), Some(2 * TICK));
        for notify in sender.send(0, &first, 0) { replica.apply(notify); }
        let ack = replica.reply(0).unwrap();
        assert_eq!(sender.heard(&ack, 0), vec![]);
        // The change goes: its root comes, its chunk is lost.
        let pushed = sender.send(0, &changed, TICK);
        assert_eq!(pushed.len(), 2);
        replica.apply(pushed[0].clone());
        let (mut up, mut down) = (replica.reply(0).into_iter().collect::<Vec<_>>(), Vec::new());
        for now in (3 * TICK..=60 * TICK).step_by(2 * TICK as usize) {
            for notify in std::mem::take(&mut down) { replica.apply(notify); }
            if replica.state() == Some(&sender.state) { return Some(now) }
            down = up.iter().flat_map(|command| sender.heard(command, now)).collect();
            down.extend(sender.poll(0, now));
            up = replica.reply(0).into_iter().collect();
        }
        None
    };
    assert_eq!((complete(true), complete(false)), (Some(5 * TICK), Some(21 * TICK)));
}

/// A screen's have-set that holds an older screen whole is behind (the newest is on its way): not answered. One
/// lacking a chunk of the newest that went too lately to have come is not answered either; three quarters of a round
/// trip after it went, it is (the chunk was lost).
#[test]
fn a_screens_have_set_is_answered_only_when_something_was_lost() {
    let (first, second) = (Rng(1).bytes(2 * CHUNK), Rng(2).bytes(3 * CHUNK));
    let mut sender = Sender::screen();
    (sender.resend.rto, sender.resend.rtt) = (Some(10 * TICK), Some(2 * TICK));
    sender.send(0, &first, 0);
    let old = sender.state.root();
    sender.send(0, &second, TICK);
    let have = |root: Hash, count, held| Command::Have(StateHaveParams { object: 0, root: root.to_vec(), count, held });
    let behind = sender.heard(&have(old, 2, vec![(0, 2)]), 2 * TICK);
    let lacking = have(sender.state.root(), 3, vec![(0, 2)]);
    let early = sender.heard(&lacking, 2 * TICK);
    let late = sender.heard(&lacking, 6 * TICK);
    assert_eq!((behind, early, late), (vec![], vec![], sender.state.push(0, &vec![(2, 1)])));
}

/// A few overwrites, inserts, removals, appends or truncations.
fn edit(rng: &mut Rng, mut bytes: Vec<u8>) -> Vec<u8> {
    for _ in 0..1 + rng.below(3) {
        let at = rng.below(bytes.len() + 1);
        let n = rng.below(3 * CHUNK);
        match rng.below(4) {
            0 => drop(bytes.splice(at..at, rng.bytes(n))),
            1 => drop(bytes.drain(at..(at + n).min(bytes.len()))),
            2 => bytes.extend(rng.bytes(n)),
            _ => { let end = (at + n).min(bytes.len()); let fresh = rng.bytes(end - at); bytes[at..end].copy_from_slice(&fresh) }
        }
    }
    bytes
}
