use super::*;
use crate::aes::Aes128;
use crate::fixture::{captures, example, example_table};
use crate::mosh::{TRANSPORT, connect::Key};

fn ocb(key: &[u8; 16]) -> Ocb<Aes128> {
    Ocb::new(Aes128::new(key).unwrap(), 16)
}

fn reencode(ocb: &Ocb<Aes128>, d: &Datagram) -> Vec<u8> {
    let mut out = Vec::new();
    d.encode(ocb, 2, &mut out);
    out
}

/// The spec's example datagrams: the fields its table lists, the plaintext it shows, and encoding those fields again
/// gives the same bytes.
#[test]
fn example_datagrams() {
    let (key, layers) = example();
    let (ocb, rows) = (ocb(&key), example_table());
    let mut plain = Vec::new();
    for l in &layers {
        let row = &rows[l.number];
        let d = decode(&ocb, 2, &l.datagram, &mut plain).unwrap();
        let expected = Datagram { from: row.from, seq: row.seq, stamp: row.stamp, reply: row.reply, payload: &l.plaintext[4..] };
        assert_eq!((d, l.datagram.len()), (expected, row.len), "datagram {}", l.number);
        assert_eq!(reencode(&ocb, &d), l.datagram);
    }
}

/// Every datagram of every interop capture authenticates with the session's key, comes from the side that sent it
/// with sequence numbers 0, 1, 2, ... per side, and re-encodes to the same bytes; so does its fragment from its header
/// fields.
#[test]
fn corpus_datagrams() {
    let (mut total, all) = (0, captures());
    for c in &all {
        let ocb = ocb(&Key::parse(&c.key).unwrap().0);
        let mut plain = Vec::new();
        for side in [Role::Client, Role::Server] {
            let sent = c.sent(side);
            let decoded: Vec<(Role, u64)> = sent.iter().map(|data| {
                let d = decode(&ocb, 2, data, &mut plain).unwrap();
                assert_eq!(&reencode(&ocb, &d), data, "{} {side:?} {}", c.name, d.seq);
                let mut piece = Vec::new();
                crate::fragment::Fragment::decode(d.payload).unwrap().encode(&mut piece);
                assert_eq!(piece, d.payload, "{} {side:?} {}", c.name, d.seq);
                (d.from, d.seq)
            }).collect();
            assert_eq!(decoded, (0..sent.len() as u64).map(|s| (side, s)).collect::<Vec<_>>(), "{}", c.name);
            total += sent.len();
        }
    }
    let lines = all.iter().flat_map(|c| &c.lines).filter(|l| matches!(l, crate::fixture::Line::Send { .. })).count();
    assert_eq!((total, total > 0), (lines, true));
}

/// What a link drops: too short, too long, its own direction, and any single flipped bit or a different key.
#[test]
fn drops() {
    let (key, layers) = example();
    let data = &layers[0].datagram;
    let mut server = Link::new(ocb(&key), Role::Server, TRANSPORT);
    let mut client = Link::new(ocb(&key), Role::Client, TRANSPORT);
    assert_eq!(client.open(0, false, data).map(|r| r.0), Err(Drop::Direction));
    assert_eq!(server.open(0, false, &data[..27]).map(|r| r.0), Err(Drop::Size));
    assert_eq!(server.open(0, false, &[data.as_slice(), &[0; 2049]].concat()[..2049]).map(|r| r.0), Err(Drop::Size));
    assert_eq!(server.open(0, false, &[data.as_slice(), &[0; 2048]].concat()[..2048]).map(|r| r.0), Err(Drop::Auth));
    for bit in 0..data.len() * 8 {
        let mut bad = data.clone();
        bad[bit / 8] ^= 0x80 >> (bit % 8);
        let expected = if bit == 0 { Drop::Direction } else { Drop::Auth };
        assert_eq!(server.open(0, false, &bad).map(|r| r.0), Err(expected), "bit {bit}");
    }
    let mut other = Link::new(ocb(&[7; 16]), Role::Server, TRANSPORT);
    assert_eq!(other.open(0, false, data).map(|r| r.0), Err(Drop::Auth));
    assert_eq!(server.counts(), Counts::default());
    assert_eq!(server.open(0, false, data).map(|r| r.0), Ok(Opened { seq: 0, fresh: true }));
}

/// What a datagram from `from` sealed at `now` carries: (seq, stamp, reply).
fn sealed(from: &mut Link<Ocb<Aes128>>, key: &[u8; 16], now: u64) -> (Vec<u8>, (u64, u64, u64)) {
    let mut out = Vec::new();
    from.seal(now, b"x", &mut out).unwrap();
    let mut plain = Vec::new();
    let d = decode(&ocb(key), 2, &out, &mut plain).unwrap();
    let fields = (d.seq, d.stamp, d.reply);
    (out, fields)
}

/// Timestamps and the round-trip estimate (spec 3.4, 3.5) over a scripted exchange on one clock: each fresh timestamp
/// is echoed once, adjusted for the time held, only while held less than 1000 ms; late datagrams change nothing; a
/// congestion mark costs 500 ms; the clock wraps at 65536 and never sends 65535; samples of 5000 ms or more are
/// ignored; SRTT and RTTVAR follow RFC 6298's gains from 1000 / 500, and the RTO is clamped to 50..1000.
#[test]
fn stamps_and_rtt() {
    let key = [3; 16];
    let mut client = Link::new(ocb(&key), Role::Client, TRANSPORT);
    let mut server = Link::new(ocb(&key), Role::Server, TRANSPORT);
    let rtt = |l: &Link<Ocb<Aes128>>| (l.srtt(), l.rto());
    let mut log = vec![rtt(&client)];
    let (a, fa) = sealed(&mut client, &key, 65_000);
    let (b, fb) = sealed(&mut client, &key, 65_535);
    server.open(65_540, false, &b).unwrap();
    server.open(65_541, false, &a).unwrap();
    let (c, fc) = sealed(&mut server, &key, 65_600);
    let (_, fd) = sealed(&mut server, &key, 65_700);
    client.open(65_610, false, &c).unwrap();
    log.push(rtt(&client));
    assert_eq!([fa, fb, fc, fd], [(0, 65_000, 65_535), (1, 0, 65_535), (0, 64, 60), (1, 164, 65_535)]);
    // Round trips of 100, 130 (congestion-marked) and 60 ms with the server holding each timestamp 10 ms.
    for (i, (total, congested)) in [(100, false), (130, true), (60, false)].into_iter().enumerate() {
        let now = 70_000 + 1_000 * i as u64;
        let (out, _) = sealed(&mut client, &key, now);
        server.open(now + 10, congested, &out).unwrap();
        let (back, _) = sealed(&mut server, &key, now + 20);
        client.open(now + total, false, &back).unwrap();
        log.push(rtt(&client));
    }
    let (out, _) = sealed(&mut client, &key, 80_000);
    server.open(80_000, false, &out).unwrap();
    let (back, _) = sealed(&mut server, &key, 80_000);
    client.open(85_000, false, &back).unwrap();
    log.push(rtt(&client));
    let (out, _) = sealed(&mut client, &key, 90_000);
    server.open(90_000, false, &out).unwrap();
    assert_eq!(sealed(&mut server, &key, 91_000).1.2, 65_535);
    let rto = |s: f64, v: f64| ((s + 4.0 * v).ceil() as u64).clamp(50, 1000);
    let mut expected = vec![(1000.0, 1000)];
    let (mut s, mut v) = (14.0, 7.0);
    expected.push((s, rto(s, v)));
    for r in [90.0, 620.0, 50.0] {
        v = 0.75 * v + 0.25 * (s - r).abs();
        s = 0.875 * s + 0.125 * r;
        expected.push((s, rto(s, v)));
    }
    expected.push(*expected.last().unwrap());
    assert_eq!(log, expected);
}

/// Late and duplicate datagrams are passed up but update nothing; counts track received, late and the next sequence.
#[test]
fn late() {
    let key = [9; 16];
    let mut client = Link::new(ocb(&key), Role::Client, TRANSPORT);
    let mut server = Link::new(ocb(&key), Role::Server, TRANSPORT);
    let sent: Vec<Vec<u8>> = (0..4).map(|i| sealed(&mut client, &key, 1000 + i).0).collect();
    let order = [2, 0, 3, 3, 1];
    let opened: Vec<(Opened, Option<u64>)> = order.iter().enumerate().map(|(t, &i)| {
        let (o, payload) = server.open(2000 + t as u64, false, &sent[i]).unwrap();
        assert_eq!(payload, b"x");
        (o, server.heard())
    }).collect();
    let fresh = |seq, fresh, heard| (Opened { seq, fresh }, Some(heard));
    assert_eq!(opened, [fresh(2, true, 2000), fresh(0, false, 2000), fresh(3, true, 2002), fresh(3, false, 2002), fresh(1, false, 2002)]);
    assert_eq!(server.counts(), Counts { received: 5, late: 3, next: 4 });
    let (_, (_, _, reply)) = sealed(&mut server, &key, 2010);
    assert_eq!(reply, 1003 + 8);
}

/// The block budget (spec 3.3): each datagram adds ceil(plaintext / 16) blocks (plaintext = 4 timestamp bytes and the
/// payload; the tag does not count); the datagram whose blocks would reach the budget is refused, and so is every one
/// after it.
#[test]
fn exhausted() {
    let config = transport::Config { blocks: 10, ..TRANSPORT };
    let mut link = Link::new(ocb(&[1; 16]), Role::Client, config);
    // Plaintexts 16, 17, 32, 48, 16 bytes: 1, 2, 2, 3, 1 blocks (totals 1, 3, 5, 8, 9); then 4 bytes would reach 10.
    let results: Vec<bool> = [12, 13, 28, 44, 12, 0, 0].iter().map(|&n| link.seal(0, &vec![7; n], &mut Vec::new()).is_ok()).collect();
    assert_eq!(results, [true, true, true, true, true, false, false]);
}

use crate::transport;
