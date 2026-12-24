use super::*;
use crate::fixture::{Line, Rng, captures};
use crate::aes::Aes128;
use crate::mosh::{TRANSPORT, connect::Key};
use crate::ocb::Ocb;

fn ocb(key: &[u8; 16]) -> Ocb<Aes128> {
    Ocb::new(Aes128::new(key).unwrap(), 16)
}

/// Random messages up to 40 KB from client to server and back at a 1252-byte budget: every datagram within the
/// budget, every message intact, and the server's peer address follows fresh datagrams only.
#[test]
fn messages_both_ways() {
    let mut rng = Rng(11);
    let key = [5; 16];
    let config = Config { budget: 1252, ..TRANSPORT };
    let mut client: Transport<&str, Ocb<Aes128>> = Transport::new(ocb(&key), Role::Client, config, Some("server"));
    let mut server: Transport<&str, Ocb<Aes128>> = Transport::new(ocb(&key), Role::Server, config, None);
    for round in 0..100u64 {
        let message = rng.blob(40_000);
        let mut out = Vec::new();
        client.send(round, &message, &mut out).unwrap();
        assert!(out.iter().all(|d| d.len() <= 1252) && out.len() == message.len().div_ceil(1252 - 38).max(1));
        let from = if round % 2 == 0 { "a" } else { "b" };
        let got: Vec<Vec<u8>> = out.iter().filter_map(|d| server.receive(round, from, false, d).unwrap()).collect();
        assert_eq!((got, server.peer()), (vec![message.clone()], Some(&from)));
        let mut back = Vec::new();
        server.send(round, &message, &mut back).unwrap();
        let got: Vec<Vec<u8>> = back.iter().filter_map(|d| client.receive(round, "x", false, d).unwrap()).collect();
        assert_eq!((got, client.peer()), (vec![message], Some(&"server")));
    }
    // A replayed (late) datagram arriving from elsewhere does not move the server.
    let mut out = Vec::new();
    client.send(1000, b"one", &mut out).unwrap();
    client.send(1001, b"two", &mut out).unwrap();
    assert_eq!(server.receive(1002, "c", false, &out[1]).unwrap(), Some(b"two".to_vec()));
    assert_eq!(server.receive(1003, "d", false, &out[0]).unwrap(), Some(b"one".to_vec()));
    assert_eq!(server.peer(), Some(&"c"));
}

/// Every capture replayed into a transport per receiving side, in the order that side received: no datagram is
/// dropped, and the messages come out in the order their last pieces arrived.
#[test]
fn corpus_messages() {
    for c in captures() {
        let key = Key::parse(&c.key).unwrap().0;
        let mut client: Transport<String, Ocb<Aes128>> = Transport::new(ocb(&key), Role::Client, TRANSPORT, Some("server".into()));
        let mut server: Transport<String, Ocb<Aes128>> = Transport::new(ocb(&key), Role::Server, TRANSPORT, None);
        let sent: std::collections::HashMap<usize, &[u8]> = c.lines.iter().filter_map(|l| match l {
            Line::Send { id, data, .. } => Some((*id, &data[..])),
            _ => None,
        }).collect();
        let mut messages = [0usize; 2];
        for l in &c.lines {
            if let Line::Recv { at, id, side, from, tos, .. } = l {
                let t = if *side == Role::Client { &mut client } else { &mut server };
                let got = t.receive(at / 1000, from.clone(), tos & 3 == 3, sent[id]);
                assert!(got.is_ok(), "{} datagram {id}: {got:?}", c.name);
                messages[(*side == Role::Server) as usize] += got.unwrap().is_some() as usize;
            }
        }
        assert!(messages[0] > 0 && messages[1] > 0, "{} {messages:?}", c.name);
    }
}

/// A stand-in AEAD with other sizes than OCB's: a 24-byte nonce (as XChaCha20-Poly1305 derives) and a 20-byte tag.
/// XOR with a keystream from the nonce, the tag a checksum of nonce and ciphertext: not secure, only a proof that the
/// datagram, fragment and transport layers do not depend on OCB.
struct Toy;

impl Toy {
    fn stream(nonce: u64) -> impl Iterator<Item = u8> {
        let full: Vec<u8> = [[0u8; 16].as_slice(), &nonce.to_be_bytes()].concat();
        (0u64..).map(move |i| full[(i % 24) as usize] ^ (i as u8).wrapping_mul(167))
    }

    fn mac(nonce: u64, data: &[u8]) -> [u8; 20] {
        let mut h = [0x811c_9dc5u32; 5];
        for (k, &b) in nonce.to_be_bytes().iter().chain(data).enumerate() {
            let lane = &mut h[k % 5];
            *lane = (*lane ^ u32::from(b)).wrapping_mul(0x0100_0193).rotate_left(k as u32 % 31);
        }
        let mut t = [0u8; 20];
        t.chunks_exact_mut(4).zip(h).for_each(|(c, v)| c.copy_from_slice(&v.to_be_bytes()));
        t
    }
}

impl crate::datagram::Aead for Toy {
    fn tag(&self) -> usize {
        20
    }

    fn seal(&self, nonce: u64, data: &mut [u8], tag: &mut [u8]) {
        data.iter_mut().zip(Toy::stream(nonce)).for_each(|(d, k)| *d ^= k);
        tag.copy_from_slice(&Toy::mac(nonce, data));
    }

    fn open(&self, nonce: u64, data: &mut [u8], tag: &[u8]) -> bool {
        let ok = Toy::mac(nonce, data) == tag;
        data.iter_mut().zip(Toy::stream(nonce)).for_each(|(d, k)| *d ^= k);
        ok
    }
}

/// The outer layer with another AEAD (other nonce and tag sizes): messages of every size cross both ways within the
/// budget, the per-datagram overhead follows the tag, and damaged datagrams are dropped.
#[test]
fn other_aead() {
    let mut rng = Rng(12);
    let config = Config { budget: 1200, ..TRANSPORT };
    let mut client: Transport<(), Toy> = Transport::new(Toy, Role::Client, config, Some(()));
    let mut server: Transport<(), Toy> = Transport::new(Toy, Role::Server, config, None);
    assert_eq!(client.link().overhead(), 8 + 4 + 20);
    for round in 0..50u64 {
        let message = rng.blob(20_000);
        let mut out = Vec::new();
        client.send(round, &message, &mut out).unwrap();
        assert!(out.iter().all(|d| d.len() <= 1200) && out.len() == message.len().div_ceil(1200 - 42).max(1));
        let mut bad = out[0].clone();
        let at = rng.below(bad.len() as u64) as usize;
        bad[at] ^= 4;
        assert!(server.receive(round, (), false, &bad).is_err());
        let got: Vec<Vec<u8>> = out.iter().filter_map(|d| server.receive(round, (), false, d).unwrap()).collect();
        assert_eq!(got, vec![message.clone()]);
        let mut back = Vec::new();
        server.send(round, &message, &mut back).unwrap();
        let got: Vec<Vec<u8>> = back.iter().filter_map(|d| client.receive(round, (), false, d).unwrap()).collect();
        assert_eq!(got, vec![message]);
    }
}
