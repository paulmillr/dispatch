use super::*;
use crate::fixture::{Rng, hex, read, vectors};

/// The inputs of fixtures/zlib.txt, rebuilt as zlib.py describes them.
fn source(name: &str) -> Vec<u8> {
    match name {
        "empty" => vec![],
        "zeros" => vec![0; 33000],
        "cycle" => (0..4096).map(|i| i as u8).collect(),
        "lcg" => (0..2000).scan(1u64, |x, _| {
            *x = (*x * 1103515245 + 12345) % (1 << 31);
            Some((*x >> 16) as u8)
        }).collect(),
        "capture" => hex(vectors(&read("fixtures/zlib.txt"), "source").find(|v| v[0] == "capture").unwrap()[1]),
        _ => unreachable!("{name}"),
    }
}

fn inflated(data: &[u8], limit: usize) -> Result<Vec<u8>, Error> {
    let mut out = b"kept".to_vec();
    inflate(data, limit, &mut out).map(|()| out.split_off(4))
}

/// Every stream zlib made (all block types, levels, strategies, a 512-byte window, sync and full flushes) inflates to
/// its input; streams with a preset dictionary are refused.
#[test]
fn inflates_zlib_streams() {
    let text = read("fixtures/zlib.txt");
    let streams: Vec<_> = vectors(&text, "zlib").collect();
    assert_eq!(streams.len(), 54);
    for v in streams {
        assert_eq!(inflated(&hex(v[2]), usize::MAX), Ok(source(v[0])), "{} {}", v[0], v[1]);
    }
    for v in vectors(&text, "dict") {
        assert_eq!(inflated(&hex(v[2]), usize::MAX), Err(Error::Invalid), "{}", v[0]);
    }
}

/// The output limit: exactly the size passes, one byte less fails with `Limit` (stored and Huffman blocks alike).
#[test]
fn limit() {
    let text = read("fixtures/zlib.txt");
    for v in vectors(&text, "zlib").filter(|v| v[0] != "empty") {
        let (data, size) = (hex(v[2]), source(v[0]).len());
        assert_eq!(inflated(&data, size).map(|o| o.len()), Ok(size), "{} {}", v[0], v[1]);
        assert_eq!(inflated(&data, size - 1), Err(Error::Limit), "{} {}", v[0], v[1]);
    }
}

/// Every proper prefix of every stream, every stream with a byte appended, and random bit flips: an error or (for
/// flips the checksum misses) some output, never a panic, never more than the limit.
#[test]
fn damaged() {
    let text = read("fixtures/zlib.txt");
    let mut rng = Rng(4);
    for v in vectors(&text, "zlib") {
        let data = hex(v[2]);
        for cut in 0..data.len() {
            assert_eq!(inflated(&data[..cut], usize::MAX), Err(Error::Invalid), "{} {} cut {cut}", v[0], v[1]);
        }
        assert_eq!(inflated(&[&data[..], &[0]].concat(), usize::MAX), Err(Error::Invalid));
        for _ in 0..200 {
            let mut bad = data.clone();
            for _ in 0..1 + rng.below(3) {
                let at = rng.below(bad.len() as u64) as usize;
                bad[at] ^= 1 << rng.below(8);
            }
            if let Ok(out) = inflated(&bad, 50000) {
                assert!(out.len() <= 50000);
            }
        }
    }
}

/// deflate then inflate gives the input back, for the fixture inputs, random-length slices of real data, random
/// bytes and long runs; and on real data the output is no larger than zlib's default level plus 2%.
#[test]
fn deflate_round_trip() {
    let mut rng = Rng(5);
    let capture = source("capture");
    let mut inputs: Vec<Vec<u8>> = ["empty", "zeros", "cycle", "lcg", "capture"].map(source).into();
    for _ in 0..200 {
        let (at, len) = (rng.below(capture.len() as u64) as usize, rng.below(5000) as usize);
        inputs.push(capture[at..(at + len).min(capture.len())].to_vec());
        inputs.push(rng.blob(3000));
    }
    inputs.push(capture.clone());
    inputs.push([vec![7; 70000], capture.clone(), vec![0; 300]].concat());
    for input in &inputs {
        let mut out = Vec::new();
        deflate(input, &mut out);
        assert_eq!(inflated(&out, input.len()), Ok(input.clone()), "{} bytes", input.len());
    }
    let text = read("fixtures/zlib.txt");
    let zlib = vectors(&text, "zlib").find(|v| v[0] == "capture" && v[1] == "6-15-8-0-none").map(|v| hex(v[2]).len()).unwrap();
    let mut out = Vec::new();
    deflate(&source("capture"), &mut out);
    assert!(out.len() * 100 <= zlib * 102, "{} vs zlib {zlib}", out.len());
}

/// The vector Adler-32 (SSSE3 or NEON, where the CPU has it) equals the plain one for every length up to 600 at every
/// alignment, and across the run size on all-0xff data (the largest sums).
#[test]
fn adler_paths() {
    let mut rng = Rng(7);
    let data = rng.bytes(700);
    for len in 0..600 {
        for at in 0..4 {
            assert_eq!(adler32(&data[at..at + len]), adler32_plain(&data[at..at + len]), "len {len} at {at}");
        }
    }
    for len in [5551, 5552, 5553, 11104, 70000] {
        let ff = vec![0xff; len];
        assert_eq!(adler32(&ff), adler32_plain(&ff), "len {len}");
    }
}

/// Adler-32 of RFC 1950's definition, computed the slow way (one modulo per byte), over lengths crossing the run size.
#[test]
fn adler() {
    let mut rng = Rng(6);
    for len in [0, 1, 5551, 5552, 5553, 20000] {
        let data = vec![0xff; len].into_iter().chain(rng.bytes(len)).collect::<Vec<u8>>();
        let (a, b) = data.iter().fold((1u32, 0u32), |(a, b), &x| ((a + u32::from(x)) % 65521, (b + (a + u32::from(x)) % 65521) % 65521));
        assert_eq!(adler32(&data), b << 16 | a, "{len}");
    }
}

/// Every gzip member Python's gzip module made (as scripts/build-ssh-helper.py bundles the app's helpers, and with the
/// name field) expands to its input within exactly its size; a member cut short, with bytes after it, a wrong length or
/// a zlib stream instead is refused.
#[test]
fn gunzips_gzip_members() {
    let text = read("fixtures/zlib.txt");
    let members: Vec<_> = vectors(&text, "gzip").collect();
    assert_eq!(members.len(), 10);
    let gunzipped = |data: &[u8], limit| {
        let mut out = b"kept".to_vec();
        gunzip(data, limit, &mut out).map(|()| out.split_off(4))
    };
    for v in members {
        let (member, input) = (hex(v[2]), source(v[0]));
        assert_eq!(gunzipped(&member, input.len()), Ok(input.clone()), "{} {}", v[0], v[1]);
        let mut longer = member.clone();
        longer.push(0);
        let mut wrong = member.clone();
        let at = wrong.len() - 4;
        wrong[at] ^= 1;
        for bad in [&member[..member.len() - 1], &longer[..], &wrong[..]] {
            assert_eq!(gunzipped(bad, usize::MAX), Err(Error::Invalid), "{} {}", v[0], v[1]);
        }
    }
    let zlib = hex(vectors(&text, "zlib").next().unwrap()[2]);
    assert_eq!(gunzipped(&zlib, usize::MAX), Err(Error::Invalid));
}
