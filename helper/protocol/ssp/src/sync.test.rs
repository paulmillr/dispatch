use super::*;
use crate::fixture::Rng;
use crate::mosh;
use crate::transport::Role;

/// A text whose diff is `KEEP:SUFFIX` (keep that many bytes of the base, append the suffix): applied to any other base
/// than the one it was made from, it gives a different text, so a wrong base shows.
#[derive(Debug, Clone, PartialEq, Default)]
struct Doc(String);

impl State for Doc {
    fn diff(&self, base: &Self, out: &mut Vec<u8>) {
        if self != base {
            let keep = self.0.bytes().zip(base.0.bytes()).take_while(|(a, b)| a == b).count();
            out.extend(format!("{keep}:{}", &self.0[keep..]).bytes());
        }
    }

    fn apply(&mut self, diff: &[u8]) -> Result<(), Invalid> {
        let text = std::str::from_utf8(diff).map_err(|_| Invalid)?;
        let (keep, suffix) = text.split_once(':').ok_or(Invalid)?;
        let keep: usize = keep.parse().map_err(|_| Invalid)?;
        if keep > self.0.len() {
            return Err(Invalid);
        }
        self.0 = format!("{}{suffix}", &self.0[..keep]);
        Ok(())
    }
}

const SRTT: f64 = 100.0;
const RTO: u64 = 300;

fn engine(role: Role) -> Engine<Doc, Doc> {
    Engine::new(mosh::sync(role), Doc::default(), Doc::default(), 0)
}

/// A sent message as (time, base, target, ack, floor, diff).
type Sent = (u64, u64, u64, u64, u64, String);

enum Event {
    Change(&'static str),
    Receive(u64, u64, u64, u64, &'static str),
    Shutdown,
}

/// Runs an engine from 0 to `end` ms: events at their times, a poll at every deadline; returns what it sent.
fn run(e: &mut Engine<Doc, Doc>, end: u64, events: Vec<(u64, Event)>) -> Vec<Sent> {
    let (mut out, mut events, mut now) = (Vec::new(), events.into_iter().peekable(), 0);
    while now <= end {
        while let Some((_, event)) = events.next_if(|(t, _)| *t <= now) {
            match event {
                Event::Change(text) => e.local_mut(now).0 = text.into(),
                Event::Receive(base, target, ack, floor, diff) => {
                    e.receive(now, &Message { base, target, ack, floor, diff: diff.into() }).unwrap();
                }
                Event::Shutdown => e.shutdown(now),
            }
        }
        if let Some(m) = e.poll(now, SRTT, RTO) {
            out.push((now, m.base, m.target, m.ack, m.floor, String::from_utf8(m.diff).unwrap()));
        }
        let next = e.deadline(now, SRTT, RTO).unwrap_or(u64::MAX).max(now + 1);
        now = next.min(events.peek().map_or(u64::MAX, |(t, _)| *t)).max(now + 1);
    }
    out
}

fn sent(list: &[(u64, u64, u64, u64, u64, &str)]) -> Vec<Sent> {
    list.iter().map(|&(t, b, n, a, f, d)| (t, b, n, a, f, d.to_string())).collect()
}

/// Server timers (spec 6.6) with SRTT 100 (interval 50) and RTO 300: the first send at start; a change goes out after
/// the 8 ms collection delay, from the acknowledged base when that diff is near enough; unheard peers get only
/// heartbeats (resending the newest state under its number); a new non-empty peer state is acknowledged within 100 ms
/// by a new empty state; while the peer was heard within 10 s, once the oldest unacknowledged state is RTO + 100 old
/// the newest is resent from the acknowledged state at every send interval; after that window only heartbeats.
#[test]
fn timers() {
    let mut e = engine(Role::Server);
    let trace = run(&mut e, 20_000, vec![
        (100, Event::Change("a")),
        (3200, Event::Receive(0, 1, 2, 0, "0:x")),
        (3500, Event::Change("ab")),
        (3510, Event::Change("abc")),
    ]);
    assert_eq!(trace[..8], sent(&[
        (0, 0, 1, 0, 0, ""),
        (108, 0, 2, 0, 0, "0:a"),
        (3108, 0, 2, 0, 0, "0:a"),
        (3300, 2, 3, 1, 2, ""),
        (3508, 2, 4, 1, 2, "1:b"),
        (3558, 2, 5, 1, 2, "1:bc"),
        (3700, 2, 5, 1, 2, "1:bc"),
        (3750, 2, 5, 1, 2, "1:bc"),
    ]));
    assert!(trace[6..].iter().all(|t| (t.1, t.2, t.3, t.4, t.5.as_str()) == (2, 5, 1, 2, "1:bc")));
    let times: Vec<u64> = trace.iter().map(|t| t.0).collect();
    let expected: Vec<u64> = [0, 108, 3108, 3300, 3508, 3558].into_iter().chain((3700..13_200).step_by(50)).chain([16_150, 19_150]).collect();
    assert_eq!(times, expected);
}

/// With one unacknowledged state and the peer heard, it is resent every RTO + 100 ms (each resend moves F, spec 6.6
/// and 11); with several, every send interval once F has passed (`timers`).
#[test]
fn resend_one_state() {
    let mut e = engine(Role::Server);
    let trace = run(&mut e, 1500, vec![(50, Event::Receive(0, 1, 1, 0, "")), (100, Event::Change("a"))]);
    assert_eq!(trace.iter().map(|t| (t.0, t.2)).collect::<Vec<_>>(), [(0, 1), (108, 2), (508, 2), (908, 2), (1308, 2)]);
}

/// While unacknowledged data is resent at the send interval (spec 6.6 case 2), a change since the last send that was
/// undone holds the next resend until the collection delay after it.
#[test]
fn resend_waits_for_collection() {
    let mut e = engine(Role::Server);
    let trace = run(&mut e, 920, vec![
        (100, Event::Change("a")),
        (300, Event::Receive(0, 1, 0, 0, "0:x")),
        (400, Event::Change("ab")),
        (845, Event::Change("abc")),
        (845, Event::Change("ab")),
    ]);
    let times: Vec<u64> = trace.iter().map(|t| t.0).collect();
    let expected: Vec<u64> = [0, 108].into_iter().chain((400..=800).step_by(50)).chain([853, 903]).collect();
    assert_eq!(times, expected);
}

/// A local state changed back to what the peer acknowledged, while a newer different state is out: it goes out as a new
/// state with an empty diff from the acknowledged one (the peer must leave the newer state), after the collection
/// delay, and the timers rest after it.
#[test]
fn back_to_acknowledged() {
    let mut e = engine(Role::Server);
    let trace = run(&mut e, 2000, vec![(100, Event::Change("a")), (1000, Event::Change(""))]);
    assert_eq!(trace, sent(&[(0, 0, 1, 0, 0, ""), (108, 0, 2, 0, 0, "0:a"), (1008, 0, 3, 0, 0, "")]));
    assert_eq!(e.deadline(2000, SRTT, RTO), Some(4008));
}

/// The collection delay starts at the first edit that changes the state (differential case T1): an edit that leaves
/// it as it was (here at 1600) does not start it, so the change at 1630 still waits its 8 ms.
#[test]
fn collection_starts_at_a_change() {
    let mut e = engine(Role::Server);
    let trace = run(&mut e, 2000, vec![(100, Event::Change("a")), (1600, Event::Change("a")), (1630, Event::Change("ax"))]);
    assert_eq!(trace.iter().map(|t| t.0).collect::<Vec<_>>(), [0, 108, 1638]);
}

/// The sent list's cap (spec 6.3): right after a state is appended, 33 entries lose the 16th from the newest end.
#[test]
fn sent_cap() {
    let mut e = engine(Role::Client);
    let changes = (1..=40).map(|i| (100 * i, Event::Change(["a", "b"][i as usize % 2]))).collect();
    run(&mut e, 4100, changes);
    let numbers: Vec<u64> = e.sent.iter().map(|s| s.number).collect();
    assert_eq!(numbers, (0..=16).chain(27..=41).collect::<Vec<u64>>());
}

/// Receive rules (spec 6.8): duplicates, unknown bases and older states change nothing visible; the floor drops held
/// states (never the newest); an empty new state does not pull the acknowledgment in; a non-empty one does.
#[test]
fn receiving() {
    let mut e = engine(Role::Client);
    let m = |base, target, floor, diff: &str| Message { base, target, ack: 0, floor, diff: diff.into() };
    let steps = [
        m(0, 2, 0, "0:ab"),
        m(0, 2, 0, "0:zz"),
        m(7, 9, 0, "0:q"),
        m(0, 1, 0, "0:a"),
        m(2, 3, 2, "2:c"),
        m(1, 4, 0, "1:x"),
        m(3, 5, 3, ""),
        m(5, 6, 9, "3:d"),
    ];
    let seen: Vec<(Option<u64>, u64, String, Vec<u64>)> = steps.iter().map(|s| {
        let r = e.receive(1000, s).unwrap();
        let (n, doc) = e.remote();
        (r, n, doc.0.clone(), e.held.iter().map(|h| h.0).collect())
    }).collect();
    let s = |r, n, d: &str, held: &[u64]| (r, n, d.to_string(), held.to_vec());
    assert_eq!(seen, [
        s(Some(2), 2, "ab", &[0, 2]),
        s(None, 2, "ab", &[0, 2]),
        s(None, 2, "ab", &[0, 2]),
        s(None, 2, "ab", &[0, 1, 2]),
        s(Some(3), 3, "abc", &[2, 3]),
        s(None, 3, "abc", &[2, 3]),
        s(Some(5), 5, "abc", &[3, 5]),
        s(Some(6), 6, "abcd", &[5, 6]),
    ]);
    assert_eq!(e.receive(1000, &m(6, 7, 0, "9:no")), Err(Invalid));
    let mut quiet = engine(Role::Client);
    quiet.poll(0, SRTT, RTO);
    quiet.receive(500, &m(0, 1, 0, "")).unwrap();
    assert_eq!(quiet.deadline(500, SRTT, RTO), Some(3000));
    quiet.receive(600, &m(1, 2, 0, "0:a")).unwrap();
    assert_eq!(quiet.deadline(600, SRTT, RTO), Some(700));
}

/// Shutdown (spec 6.11): the initiator sends `SHUTDOWN` at the send interval and is done when the peer acknowledges
/// it (clean) or, after 16 sends, once the next would be due (not clean); the other side acknowledges at the send
/// interval and is done once it sent that acknowledgment.
#[test]
fn shutdown() {
    let mut a = engine(Role::Client);
    let trace = run(&mut a, 1000, vec![(100, Event::Shutdown)]);
    assert_eq!(trace.iter().map(|t| (t.0, t.2)).collect::<Vec<_>>(), [(0, 1)].into_iter().chain((0..16).map(|i| (100 + 50 * i, SHUTDOWN))).collect::<Vec<_>>());
    assert_eq!(a.status(1000), Status::Closed { clean: false });
    // After the 16th (at 850) nothing is decided until the next wake-up, the time the next would be due (900).
    let mut waits = engine(Role::Client);
    run(&mut waits, 899, vec![(100, Event::Shutdown)]);
    assert_eq!((waits.status(899), waits.deadline(899, SRTT, RTO)), (Status::Closing, Some(900)));
    assert_eq!((waits.poll(900, SRTT, RTO), waits.status(900)), (None, Status::Closed { clean: false }));
    // Each message arriving after the 16th is a wake-up that decides (case V1): the acknowledgment first means a clean
    // end; anything else first means giving up, and an acknowledgment after it changes nothing.
    let mut late = engine(Role::Client);
    run(&mut late, 899, vec![(100, Event::Shutdown), (851, Event::Receive(0, 1, SHUTDOWN, 0, ""))]);
    assert_eq!(late.status(899), Status::Closed { clean: true });
    let mut behind = engine(Role::Client);
    let ordinary = |target| Event::Receive(0, target, 1, 0, "0:x");
    run(&mut behind, 899, vec![(100, Event::Shutdown), (851, ordinary(1)), (851, ordinary(2)), (851, Event::Receive(2, 3, SHUTDOWN, 0, ""))]);
    assert_eq!(behind.status(899), Status::Closed { clean: false });
    let mut b = engine(Role::Client);
    let trace = run(&mut b, 1000, vec![(100, Event::Shutdown), (220, Event::Receive(0, 1, SHUTDOWN, 0, ""))]);
    assert_eq!(trace.iter().map(|t| (t.0, t.2)).collect::<Vec<_>>(), [(0, 1), (100, SHUTDOWN), (150, SHUTDOWN), (200, SHUTDOWN)]);
    assert_eq!((b.status(1000), b.deadline(1000, SRTT, RTO)), (Status::Closed { clean: true }, None));
    let mut c = engine(Role::Server);
    let trace = run(&mut c, 1000, vec![(130, Event::Receive(0, SHUTDOWN, 1, 0, ""))]);
    assert_eq!(trace, sent(&[(0, 0, 1, 0, 0, ""), (130, 1, 2, SHUTDOWN, 1, "")]));
    assert_eq!(c.status(1000), Status::Closed { clean: true });
}

/// Two engines over a lossy, reordering, duplicating channel with random edits on both sides: every state a side
/// shows as the peer's newest is exactly the state the peer sent under that number, numbers only grow, sent and held
/// lists stay within their caps, and once the channel is clean both sides converge on each other's state.
#[test]
fn fuzz() {
    for seed in 0..40 {
        let mut rng = Rng(100 + seed);
        let mut sides = [engine(Role::Client), engine(Role::Server)];
        let mut history: [Vec<(u64, String)>; 2] = [vec![(0, String::new())], vec![(0, String::new())]];
        let mut wire: Vec<(u64, usize, Message)> = Vec::new();
        let mut shown = [0u64; 2];
        let (loss, end) = (rng.below(60), 20_000);
        for now in 0..end + 20_000 {
            let bad = now < end;
            for side in 0..2 {
                if bad && rng.below(300) == 0 {
                    let mut text = sides[side].local().0.clone();
                    text.truncate(rng.below(text.len() as u64 + 1) as usize);
                    text.extend((0..rng.below(5)).map(|_| (b'a' + rng.below(26) as u8) as char));
                    sides[side].local_mut(now).0 = text;
                }
                if let Some(m) = sides[side].poll(now, SRTT, RTO) {
                    history[side].push((m.target, sides[side].local().0.clone()));
                    let copies = if bad && rng.below(100) < loss { 0 } else if bad && rng.below(10) == 0 { 2 } else { 1 };
                    for _ in 0..copies {
                        let delay = if bad { 1 + rng.below(400) } else { 30 };
                        wire.push((now + delay, 1 - side, m.clone()));
                    }
                }
            }
            let (due, later): (Vec<_>, Vec<_>) = wire.drain(..).partition(|w| w.0 <= now);
            wire = later;
            for (_, to, m) in due {
                sides[to].receive(now, &m).unwrap();
                let (n, doc) = sides[to].remote();
                let sent = history[1 - to].iter().find(|h| h.0 == n).map(|h| &h.1);
                assert_eq!(sent, Some(&doc.0), "seed {seed}: state {n} differs from what was sent");
                assert!(n >= shown[to], "seed {seed}: newest went back");
                shown[to] = n;
                assert!(sides[to].sent.len() <= 32 && sides[to].held.len() <= 1024);
            }
        }
        assert!(shown.iter().all(|&n| n > 20), "seed {seed}: too little happened: {shown:?}");
        for side in 0..2 {
            assert_eq!(sides[1 - side].remote().1, sides[side].local(), "seed {seed}: no convergence");
            assert_eq!(&sides[side].sent[0].state, sides[side].local(), "seed {seed}: current state not acknowledged");
        }
    }
}

#[test]
fn a_stationary_floor_cannot_grow_held_states_past_capacity() {
    let mut e = engine(Role::Client);
    e.config.held = (3, 15_000);
    for target in 1..20 {
        let m = Message { base: 0, target, floor: 0, ack: 0, diff: Vec::new() };
        assert_eq!(e.receive(target * 15_000, &m).unwrap(), Some(target));
        assert!(e.held.len() <= 3);
    }
}
