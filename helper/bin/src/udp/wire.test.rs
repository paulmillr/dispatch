use super::*;
const DEFLATE: u8 = 1;

#[test]
fn buckets() {
    let sizes: Vec<usize> = [0, 64, 65, 97, 200, 400, 700, 1000, 1100, 1200, 1500].iter().map(|s| bucket(*s, 1200)).collect();
    assert_eq!(sizes, [128, 128, 128, 128, 256, 512, 768, 1024, 1152, 1200, 1200]);
}

/// Bodies come back as they went, compressed or not, with either codec, whichever the other side sends with; every
/// padded datagram is a bucket.
#[test]
fn seal_open() {
    let mut r = crate::udp::fixture::Random::new(1);
    let (mut deflate, mut zstd) = (Codecs::new(DEFLATE), Codecs::new(ZSTD));
    for n in 0..1100 {
        let body: Vec<u8> = (0..n).map(|i| if i % 3 == 0 { r.next() as u8 } else { b'a' + (i % 7) as u8 }).collect();
        for (from, to) in [(&mut deflate, &mut Codecs::new(ZSTD)), (&mut zstd, &mut Codecs::new(DEFLATE))] {
            let plain = seal(&body, from, 29, 1200, true);
            assert_eq!(open(&plain, to), Some(body.clone()));
            let size = plain.len() + 29;
            assert!(size == bucket(size, 1200) || size > 1200, "{n}: {size}");
        }
    }
}

/// `pack` takes the longest prefix that fits, and its body is exactly those frames.
#[test]
fn pack_prefix() {
    let mut r = crate::udp::fixture::Random::new(8);
    for codec in [DEFLATE, ZSTD] {
        let mut codecs = Codecs::new(codec);
        for _ in 0..300 {
            let frames: Vec<Vec<u8>> = (0..r.below(40)).map(|_| (0..r.below(400)).map(|_| if r.chance(300_000) { r.next() as u8 } else { b' ' }).collect()).collect();
            let (plain, n) = pack(&frames, &mut codecs, 29, 1200, true);
            assert!(plain.len() + 29 <= 1200);
            assert_eq!(open(&plain, &mut codecs), Some(frames[..n].concat()));
            if n < frames.len() {
                assert!(seal(&frames[..n + 1].concat(), &mut codecs, 29, 1200, true).len() + 29 > 1200, "{n} of {}", frames.len());
            }
        }
    }
}

/// Whatever is packed opens on the other side: however well the frames compress, a body never decompresses past what a
/// receiver accepts (a pipe's packets are 16 KB; a flood of one repeated row compresses a hundredfold).
#[test]
fn pack_opens() {
    for codec in [DEFLATE, ZSTD] {
        let mut codecs = Codecs::new(codec);
        for budget in [1200, 1 << 14] {
            for repeat in [1, 64, 4096] {
                let frames: Vec<Vec<u8>> = (0..2000).map(|i| vec![b'y'; repeat + i % 3]).collect();
                let (plain, n) = pack(&frames, &mut codecs, 29, budget, false);
                assert!(n > 0);
                assert_eq!(open(&plain, &mut codecs), Some(frames[..n].concat()), "budget {budget}, rows of {repeat}");
            }
        }
    }
}

/// Bytes that cannot compress (a compressed file's) are not run through the compressor at all, and open as they went;
/// text is compressed, and says with which codec.
#[test]
fn incompressible() {
    let mut r = crate::udp::fixture::Random::new(3);
    let random: Vec<u8> = (0..4000).map(|_| r.next() as u8).collect();
    let text = b"the same words, again and again, as text has them; ".repeat(80);
    for codec in [DEFLATE, ZSTD] {
        let mut codecs = Codecs::new(codec);
        let mut flags = |body: &[u8]| seal(body, &mut codecs, 29, 1 << 14, false)[0];
        assert_eq!((flags(&random), flags(&text)), (0, codec));
        assert_eq!(open(&seal(&random, &mut codecs, 29, 1 << 14, false), &mut codecs), Some(random.clone()));
    }
}

/// A body that does not decompress (a broken peer, or one past the limit) is refused, never read past its buffer.
#[test]
fn corrupt() {
    let mut codecs = Codecs::new(ZSTD);
    let text = b"the same words, again and again, as text has them; ".repeat(80);
    let plain = seal(&text, &mut codecs, 29, 1 << 14, false);
    let mut r = crate::udp::fixture::Random::new(4);
    for _ in 0..2000 {
        let mut broken = plain.clone();
        let at = 2 + r.below(broken.len() as u64 - 2) as usize;
        broken[at] ^= 1 << r.below(8);
        assert!(open(&broken, &mut codecs).is_none_or(|body| body.len() <= LIMIT));
    }
}
