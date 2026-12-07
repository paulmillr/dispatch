//! Throughput on real data: every datagram of the interop captures (helper/interop/fixtures), both directions.
//! Medians of `RUNS` runs; pin to one core (`taskset -c 6 cargo bench`). OCB's batched path is checked against the
//! RFC-literal plain path on every run.

use dispatch_protocol_ssp::aes::{Aes128, Block, Cipher};
use dispatch_protocol_ssp::datagram::{self, Datagram};
use dispatch_protocol_ssp::fragment::{self, Assembler, Fragment};
use dispatch_protocol_ssp::mosh::{self, Key, item, message};
use dispatch_protocol_ssp::ocb::Ocb;
use dispatch_protocol_ssp::transport::Role;
use dispatch_protocol_ssp::zlib;
use std::hint::black_box;
use std::time::Instant;

#[path = "../src/ocb.plain.rs"]
mod plain;

const RUNS: usize = 9;

struct Session {
    ocb: Ocb<Aes128>,
    key: Key,
    /// Datagrams in send order, per sender (client, server).
    sent: [Vec<Vec<u8>>; 2],
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn captures() -> Vec<Session> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../interop/fixtures");
    let mut names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "txt")).collect();
    names.sort();
    names.iter().map(|path| {
        let text = std::fs::read_to_string(path).unwrap();
        let key = Key::parse(text.lines().find_map(|l| l.strip_prefix("key ")).unwrap()).unwrap();
        let mut sent = [Vec::new(), Vec::new()];
        for l in text.lines() {
            let w: Vec<&str> = l.split(' ').collect();
            if w.get(1) == Some(&"send") {
                sent[(w[3] == "server") as usize].push(hex(w[7]));
            }
        }
        Session { ocb: Ocb::new(Aes128::new(&key.0).unwrap(), 16), key, sent }
    }).collect()
}

/// Runs `f` `RUNS` times; prints the median run's time and the rates of `units` (datagrams or messages, bytes) per run.
fn measure(name: &str, units: (usize, usize), mut f: impl FnMut() -> u64) {
    let mut times: Vec<f64> = (0..RUNS).map(|_| {
        let start = Instant::now();
        black_box(f());
        start.elapsed().as_secs_f64()
    }).collect();
    times.sort_by(f64::total_cmp);
    let median = times[RUNS / 2];
    println!("{name:<34} {:>12.0} /s {:>9.1} MB/s   median {:>8.3} ms of {RUNS} (min {:.3}, max {:.3})",
        units.0 as f64 / median, units.1 as f64 / median / 1e6, median * 1e3, times[0] * 1e3, times[RUNS - 1] * 1e3);
}

fn main() {
    let sessions = captures();
    let all: Vec<(&Session, usize, &Vec<u8>)> = sessions.iter().flat_map(|s| (0..2).flat_map(move |side| s.sent[side].iter().map(move |d| (s, side, d)))).collect();
    let bytes: usize = all.iter().map(|d| d.2.len()).sum();
    // Every message as its sender wrote it (inflated), with its padding, per session and sender.
    let mut messages: Vec<(Vec<u8>, usize)> = Vec::new();
    let receive = |messages: &mut Vec<(Vec<u8>, usize)>| {
        let mut sum = 0u64;
        let mut plain = Vec::new();
        for s in &sessions {
            for side in 0..2 {
                let mut assembler = Assembler::new(4, mosh::TRANSPORT.message);
                for d in &s.sent[side] {
                    let datagram = datagram::decode(&s.ocb, 2, d, &mut plain).unwrap();
                    let Some(compressed) = assembler.add(Fragment::decode(datagram.payload).unwrap()).unwrap() else { continue };
                    let mut data = Vec::new();
                    zlib::inflate(&compressed, mosh::MESSAGE, &mut data).unwrap();
                    let (m, _) = message::decode(&data).unwrap();
                    sum += item::decode(&m.diff).unwrap().len() as u64 + m.target;
                    messages.push((data, side));
                }
            }
        }
        sum
    };
    receive(&mut messages);
    let compressed: Vec<Vec<u8>> = messages.iter().map(|(m, _)| {
        let mut c = Vec::new();
        zlib::deflate(m, &mut c);
        c
    }).collect();
    let message_bytes: usize = messages.iter().map(|m| m.0.len()).sum();
    // Wire size: stock's zlib (the compressed bytes in the captures) against this crate's deflate, same messages.
    let stock: usize = sessions.iter().flat_map(|s| (0..2).map(move |side| (s, side))).map(|(s, side)| {
        let mut assembler = Assembler::new(1, usize::MAX);
        s.sent[side].iter().filter_map(|d| {
            let datagram = datagram::decode(&s.ocb, 2, d, &mut Vec::new()).map(|d| d.payload.to_vec()).unwrap();
            assembler.add(Fragment::decode(&datagram).unwrap()).unwrap().map(|c| c.len())
        }).sum::<usize>()
    }).sum();
    println!("compressed: stock zlib {stock} bytes, this crate {} bytes", compressed.iter().map(Vec::len).sum::<usize>());
    println!("corpus: {} sessions, {} datagrams ({} bytes), {} messages ({} bytes inflated)", sessions.len(), all.len(), bytes, messages.len(), message_bytes);
    measure("receive: decrypt+reassemble+inflate+decode", (all.len(), bytes), || receive(&mut Vec::new()));
    let ocb = Ocb::new(Aes128::new(&sessions[0].key.0).unwrap(), 16);
    // Returns (datagrams, bytes) sent.
    let send = || {
        let (mut sent, mut out, mut plain_out) = ((0usize, 0usize), Vec::new(), Vec::new());
        for (i, (m, side)) in messages.iter().enumerate() {
            let (decoded, padding) = message::decode(m).unwrap();
            plain_out.clear();
            message::encode(&decoded, padding, &mut plain_out);
            let mut c = Vec::new();
            zlib::deflate(&plain_out, &mut c);
            let from = if *side == 1 { Role::Server } else { Role::Client };
            for piece in fragment::split(i as u64, &c, mosh::BUDGET.ipv4 - 38).unwrap() {
                let mut payload = Vec::new();
                piece.encode(&mut payload);
                out.clear();
                Datagram { from, seq: i as u64, stamp: 1, reply: 2, payload: &payload }.encode(&ocb, 2, &mut out);
                sent = (sent.0 + 1, sent.1 + out.len());
            }
        }
        sent
    };
    measure("send: encode+deflate+split+encrypt", send(), || send().1 as u64);
    measure("inflate (messages)", (messages.len(), message_bytes), || {
        compressed.iter().map(|c| {
            let mut out = Vec::new();
            zlib::inflate(c, mosh::MESSAGE, &mut out).unwrap();
            out.len() as u64
        }).sum()
    });
    measure("deflate (messages)", (messages.len(), message_bytes), || {
        messages.iter().map(|(m, _)| {
            let mut out = Vec::new();
            zlib::deflate(m, &mut out);
            out.len() as u64
        }).sum()
    });
    // OCB alone at the corpus's mean datagram size and below and above it (whole datagram plaintexts), each run
    // checking the batched path against the RFC-literal plain one.
    let aes = Aes128::new(&sessions[0].key.0).unwrap();
    let nonce = |i: usize| [[0u8; 4].as_slice(), &(i as u64).to_be_bytes()].concat();
    for size in [64, 180, 1228] {
        let payloads: Vec<Vec<u8>> = (0..2048u32).map(|i| (0..size as u32).map(|j| (i * 31 + j * 7) as u8).collect()).collect();
        let reference: Vec<Vec<u8>> = payloads.iter().enumerate().map(|(i, p)| plain::seal(&aes, 16, &nonce(i), &[], p)).collect();
        let units = (payloads.len(), payloads.len() * size);
        measure(&format!("ocb seal {size} B (batched, checked)"), units, || {
            payloads.iter().enumerate().map(|(i, p)| {
                let mut data = p.clone();
                let tag = ocb.seal(&nonce(i), &[], &mut data);
                data.extend(tag);
                assert_eq!(data, reference[i], "fast and plain OCB differ");
                data[0] as u64
            }).sum()
        });
        measure(&format!("ocb open {size} B (batched)"), units, || {
            reference.iter().enumerate().map(|(i, r)| {
                let (c, t) = r.split_at(size);
                let mut data = c.to_vec();
                assert!(ocb.open(&nonce(i), &[], &mut data, t) && data == payloads[i]);
                data[0] as u64
            }).sum()
        });
        measure(&format!("ocb seal {size} B (plain, RFC-literal)"), units, || {
            payloads.iter().enumerate().map(|(i, p)| plain::seal(&aes, 16, &nonce(i), &[], p)[0] as u64).sum()
        });
    }
    let blocks: Vec<Block> = (0..4096u32).map(|i| (i as u128 * 0x9e37_79b9).to_le_bytes()).collect();
    measure("aes-128 encrypt (8 blocks in flight)", (blocks.len(), blocks.len() * 16), || {
        let mut b = blocks.clone();
        aes.encrypt(&mut b);
        b[7][0] as u64
    });
}
