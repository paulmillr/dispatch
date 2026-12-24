use super::*;
use std::collections::BTreeSet;
use crate::{key::Key, way::Way};

struct Plain;
impl ssp::datagram::Aead for Plain {
    fn tag(&self) -> usize { 0 }
    fn seal(&self, _: u64, _: &mut [u8], _: &mut [u8]) {}
    fn open(&self, _: u64, _: &mut [u8], _: &[u8]) -> bool { true }
}

#[test]
fn background_packet_recovery_scales_but_ordered_commands_do_not() {
    let mut trace = Vec::new();
    for (item, class) in [(None, class::CONTROL), (Some(Item::Once), class::INPUT), (Some(Item::Once), class::FILES), (Some(Item::Stream { object: 0, kind: 4, start: 0, end: 1 }), class::INPUT)] {
        let mut waits = Vec::new();
        for factor in [1, 2] {
            let mut conn = Conn::new(Plain, Role::Client, 1, CONFIG);
            conn.background(factor);
            conn.send(1000, &[Candidate::new(Frame::Ping(Ping {}), item.clone(), class)]).unwrap();
            waits.push(conn.deadline().unwrap() - 1000);
        }
        trace.push(waits);
    }
    // Initial SRTT=200, RTTVAR=100; urgent PTO=425, ordinary PTO=625, including ACK delay.
    assert_eq!(trace, vec![vec![425, 850], vec![425, 850], vec![625, 1250], vec![425, 425]]);
}

#[test]
fn an_idle_measurement_waits_for_its_answer_instead_of_spinning() {
    let mut conn = Conn::new(Plain, Role::Client, 1, CONFIG);
    conn.background(1);
    assert_eq!(conn.deadline(), Some(3000));
    assert!(conn.send(3000, &[]).is_some());
    assert_eq!(conn.send(3000, &[]).map(|(_, n)| n), None);
    assert!(conn.deadline().unwrap() > 3000);
}

#[test]
fn once_lane_losses_are_counted_and_never_copied() {
    let mut conn = Conn::new(Plain, Role::Client, 1, Config { copy: 0, ..CONFIG });
    let once = Candidate::new(Frame::Ping(Ping {}), Some(Item::Once), class::INPUT);
    let (sent, _) = conn.send(0, &[once]).unwrap();
    assert_eq!(conn.copies(100), Vec::<Vec<u8>>::new());
    conn.expire(1000);
    assert_eq!(conn.stats(), Stats { sent: 1, bytes: sent.len() as u64, lost: 1, probes: 1, lost_unreliable: 1, ..Stats::default() });
}

#[test]
fn discovery_sends_padding_separately_and_raises_only_on_its_ack() {
    let key = Key([3; 16]);
    let mut a = Way::udp(key, Role::Client, CONFIG, Some(1)).unwrap();
    let mut b = Way::udp(key, Role::Server, CONFIG, None).unwrap();
    a.discover(9600);
    let data = Candidate::new(Frame::Stream(crate::frame::Stream { object: 0, kind: 4, offset: 0, data: b"hello".to_vec() }), Some(Item::Stream { object: 0, kind: 4, start: 0, end: 5 }), class::INPUT);
    let mut sizes = Vec::new();
    for now in (0..400).step_by(100) {
        let (probe, used) = a.send(now, std::slice::from_ref(&data)).unwrap();
        let got = b.open(now + 1, &probe).unwrap().opened;
        assert_eq!((used, got.frames), (0, vec![Frame::Ping(Ping {})]));
        sizes.push((probe.len(), a.budget()));
        let (ack, _) = b.send(now + 30, &[]).unwrap();
        a.open(now + 31, &ack).unwrap();
    }
    assert_eq!((sizes, a.budget()), (vec![(1200, 1200), (2400, 1200), (4800, 2400), (9600, 4800)], 9600));
    let (bytes, used) = a.send(400, &[data]).unwrap();
    let got = b.open(401, &bytes).unwrap().opened;
    assert_eq!((used, got.frames), (1, vec![Frame::Stream(crate::frame::Stream { object: 0, kind: 4, offset: 0, data: b"hello".to_vec() })]));
    assert_eq!((a.conn().unwrap().stats().lost, a.conn().unwrap().stats().mtu_probes), (0, 4));
}

#[test]
fn ack_is_sent_if_it_blocks_a_ready_frame() {
    let key = Key([3; 16]);
    let mut sender = Conn::new(key.aead(1).unwrap(), Role::Server, 1, CONFIG);
    let mut receiver = Conn::new(key.aead(1).unwrap(), Role::Client, 1, CONFIG);
    sender.largest = Some(10000);
    sender.got.extend([10000, 9999, 9995, 9990, 9980, 9970, 9950, 9900]);
    sender.unlisted.extend(sender.got.iter().map(|seq| (*seq, (0, 0))));
    sender.owed = 1;
    sender.due = Some(100);
    sender.arrived = 0;
    let mut x = 123456789u64;
    let bytes: Vec<u8> = (0..2000).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect();
    let frame = (1000..1200).map(|n| Frame::Stream(crate::frame::Stream { object: 0, kind: 5, offset: 0, data: bytes[..n].to_vec() }))
        .find(|frame| Candidate::new(frame.clone(), Some(Item::Once), class::FILES).frame.len() == 1159).unwrap();
    let candidate = Candidate::new(frame.clone(), Some(Item::Once), class::FILES);
    let (ack, count) = sender.send(0, std::slice::from_ref(&candidate)).unwrap();
    assert_eq!(count, 0);
    assert!(ack.len() <= CONFIG.budget);
    assert_eq!(receiver.open(1, &ack[1..]).unwrap().frames, Vec::<Frame>::new());
    let (data, count) = sender.send(0, &[candidate]).unwrap();
    assert_eq!(count, 1);
    assert!(data.len() <= CONFIG.budget);
    assert_eq!(receiver.open(1, &data[1..]).unwrap().frames, vec![frame]);
}

/// One way: `a` sends `count` datagrams (one a millisecond, each a stream frame and item numbered by its time) to `b`
/// over 25 ms each way, losing, reordering and duplicating by chance (per million) both ways; `b` only acknowledges.
/// Then a second of `a`'s pings without loss, so the last acks arrive. Returns the items `a` saw delivered, the frames
/// `b` got, the most numbers one of `b`'s acks listed, and the nanoseconds `a` spent opening `b`'s datagrams.
fn one_way(count: u64, (loss, reorder, duplicate): (u64, u64, u64), seed: u64) -> (BTreeSet<u64>, BTreeSet<u64>, usize, u128) {
    use crate::fixture::Random;
    use std::collections::BTreeMap;
    let mut random = Random::new(seed);
    let (mut a, mut b) = (Conn::new(Plain, Role::Client, 1, CONFIG), Conn::new(Plain, Role::Server, 1, CONFIG));
    let mut flying: BTreeMap<(u64, u64), (bool, Vec<u8>)> = BTreeMap::new();
    let (mut serial, mut delivered, mut got, mut listed, mut spent) = (0u64, BTreeSet::new(), BTreeSet::new(), 0usize, 0u128);
    let mut carry = |flying: &mut BTreeMap<(u64, u64), (bool, Vec<u8>)>, now: u64, to_b: bool, datagram: Vec<u8>, lossy: bool| {
        if lossy && random.chance(loss) { return }
        let delay = if lossy && random.chance(reorder) { 10 } else { 25 };
        for copy in 0..if lossy && random.chance(duplicate) { 2 } else { 1 } {
            serial += 1;
            flying.insert((now + delay + copy, serial), (to_b, datagram.clone()));
        }
    };
    for now in 0..count + 1000 {
        let lossy = now < count;
        if lossy || now % 100 == 0 {
            let frame = Frame::Stream(crate::frame::Stream { object: 0, kind: 4, offset: now, data: Vec::new() });
            let candidate = Candidate::new(frame, Some(Item::Stream { object: 0, kind: 4, start: now, end: now }), class::INPUT);
            if let Some((datagram, _)) = a.send(now, &[candidate]) { carry(&mut flying, now, true, datagram, lossy) }
        }
        listed = listed.max(b.unlisted.len());
        if let Some((datagram, _)) = b.send(now, &[]) { carry(&mut flying, now, false, datagram, lossy) }
        if let Some((datagram, _)) = a.send(now, &[]) { carry(&mut flying, now, true, datagram, lossy) }
        while let Some(entry) = flying.first_entry().filter(|e| e.key().0 <= now) {
            // Without its epoch (one byte here), as `Way` gives it.
            let (to_b, datagram) = entry.remove();
            if to_b {
                let frames = b.open(now, &datagram[1..]).map(|opened| opened.frames).unwrap_or_default();
                got.extend(frames.iter().filter_map(|f| match f { Frame::Stream(s) if s.offset < count => Some(s.offset), _ => None }));
            } else {
                let start = std::time::Instant::now();
                let opened = a.open(now, &datagram[1..]);
                spent += start.elapsed().as_nanos();
                let items = opened.map(|opened| opened.delivered).unwrap_or_default();
                delivered.extend(items.iter().filter_map(|i| match i { Item::Stream { start, .. } if *start < count => Some(*start), _ => None }));
            }
        }
        a.expire(now);
        b.expire(now);
    }
    (delivered, got, listed, spent)
}

/// 10,000 datagrams one way: the receiver's acks list what the sender may not know yet, a bounded number (each number
/// in at most `TOLD` acks), not the whole 4,096-datagram history; every one is acknowledged.
#[test]
fn one_way_acks_list_a_bounded_number() {
    let (delivered, got, listed, _) = one_way(10_000, (0, 0, 0), 1);
    assert_eq!((got.len(), delivered == got), (10_000, true));
    assert!(listed <= 4 * TOLD as usize, "an ack listed {listed}");
}

/// Under loss, reordering and duplicates both ways: the sender sees delivered exactly what the receiver got.
#[test]
fn acks_under_damage_tell_exactly_what_arrived() {
    for (seed, damage) in [(1, (50_000, 0, 0)), (2, (0, 250_000, 0)), (3, (0, 0, 50_000)), (4, (50_000, 250_000, 50_000))] {
        let (delivered, got, listed, _) = one_way(5_000, damage, seed);
        assert!(got.len() > 4_000 && delivered == got, "{damage:?}: got {}, delivered {}, {:?}", got.len(), delivered.len(), got.symmetric_difference(&delivered).take(10).collect::<Vec<_>>());
        assert!(listed <= 16 * TOLD as usize, "{damage:?}: an ack listed {listed}");
    }
}

/// The sender's cost of acks: 100,000 datagrams one way, what opening the receiver's acks took per datagram sent.
#[test]
#[ignore = "a measurement"]
fn bench_ack_handling() {
    for seed in 1..=3 {
        let (_, got, listed, spent) = one_way(100_000, (0, 0, 0), seed);
        println!("ACKS seed {seed}: {} datagrams, ack handling {} ns a datagram, at most {listed} listed", got.len(), spent / got.len() as u128);
    }
}

#[test]
fn one_way_ack_history_expires_without_a_matching_ack() {
    let mut conn = Conn::new(Plain, Role::Client, 1, Config { records: 3, window: 10, ..CONFIG });
    for now in 0..30 {
        conn.largest = Some(now);
        conn.owed = 1;
        conn.due = Some(now);
        conn.send(now, &[]).unwrap();
        assert!(conn.told.len() <= 3);
    }
    assert_eq!(conn.told.len(), 3);
    conn.ack(31, &Ack { largest: 100, set: vec![0], delay: 0 }, &mut Opened::default());
    assert!(conn.told.is_empty());
}

#[test]
fn only_the_first_ack_in_a_packet_is_applied() {
    let mut sender = Conn::new(Plain, Role::Client, 1, CONFIG);
    let mut receiver = Conn::new(Plain, Role::Server, 1, CONFIG);
    receiver.told.insert(7, 1);
    let mut body = Vec::new();
    for largest in [1, 7] {
        Frame::Ack(Ack { largest, delay: 0, set: vec![0] }).encode(&mut body);
    }
    Frame::Ping(Ping {}).encode(&mut body);
    let mut plain = wire::seal(&body, &mut sender.codecs, sender.overhead, CONFIG.budget, false);
    let (packet, _) = sender.seal(0, &mut plain, true, class::CONTROL, vec![], false).unwrap();
    let opened = receiver.open(1, &packet[1..]).unwrap();
    assert_eq!(opened.frames, vec![Frame::Ping(Ping {})]);
    assert!(receiver.told.contains_key(&7));
}
