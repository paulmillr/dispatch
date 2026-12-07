use super::*;
use crate::udp::{key::Key, way::Way};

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
    let data = Candidate::new(Frame::Stream(crate::udp::frame::Stream { object: 0, kind: 4, offset: 0, data: b"hello".to_vec() }), Some(Item::Stream { object: 0, kind: 4, start: 0, end: 5 }), class::INPUT);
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
    assert_eq!((used, got.frames), (1, vec![Frame::Stream(crate::udp::frame::Stream { object: 0, kind: 4, offset: 0, data: b"hello".to_vec() })]));
    assert_eq!((a.conn().unwrap().stats().lost, a.conn().unwrap().stats().mtu_probes), (0, 4));
}

#[test]
fn ack_is_sent_if_it_blocks_a_ready_frame() {
    let key = Key([3; 16]);
    let mut sender = Conn::new(key.aead(1).unwrap(), Role::Server, 1, CONFIG);
    let mut receiver = Conn::new(key.aead(1).unwrap(), Role::Client, 1, CONFIG);
    sender.largest = Some(10000);
    sender.got.extend([10000, 9999, 9995, 9990, 9980, 9970, 9950, 9900]);
    sender.owed = 1;
    sender.due = Some(100);
    sender.arrived = 0;
    let mut x = 123456789u64;
    let bytes: Vec<u8> = (0..2000).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect();
    let frame = (1000..1200).map(|n| Frame::Stream(crate::udp::frame::Stream { object: 0, kind: 5, offset: 0, data: bytes[..n].to_vec() }))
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
