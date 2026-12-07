use super::*;
use crate::fixture;
use crate::hash;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// zlib data inflated as far as asked (what an image's header needs; nothing checked past it): every stream of
/// inflate.stream (Python's zlib on the start of claude.stream: stored, fixed, dynamic, Huffman only, run lengths,
/// several blocks) gives the start of what it was made from, as many bytes as asked for (all of them at most); a
/// stream that ends before them gives nothing.
#[test]
fn inflate_gives_the_start_of_what_zlib_compressed() {
    let text = std::fs::read(format!("{}/fixtures/claude.stream", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let records = fixture::read("inflate.stream");
    let (mut got, mut want) = (Vec::new(), Vec::new());
    for pair in records.chunks(2) {
        let (stream, length) = (&pair[0].bytes, pair[1].number(0));
        got.push(hex(&hash(&text[..length])));
        want.push(pair[1].words[1].clone());
        for asked in [0, 1, 24, length / 2, length, length + 1] {
            got.push(format!("{:?}", inflate(stream, asked)));
            want.push(format!("{:?}", Some(text[..asked.min(length)].to_vec())));
        }
        got.push(format!("{:?}", inflate(&stream[..2], 1)));
        want.push(format!("{:?}", None::<Vec<u8>>));
    }
    assert_eq!(got, want);
}

/// A PNG's size is read from its header (IHDR's width and height, at their fixed place), nothing else looked at: the
/// app's 32x32 icon, as kitty.stream carries it, cut anywhere past them or with any byte changed, gives the size those
/// eight bytes say; shorter, none.
#[test]
fn a_pngs_size_is_its_headers() {
    let mut term = crate::Term::new(crate::Config { images: crate::Config::IMAGES, ..crate::Config::default() });
    let record = fixture::read("kitty.stream").into_iter().find(|record| record.kind == "out").unwrap();
    term.feed(&record.bytes);
    let placement = term.snapshot().placements[0][0].clone();
    let icon = term.blob(&placement.image.hash).unwrap().to_vec();
    assert_eq!(hex(&hash(&icon)), "03821cbdbb864dc362861b9feb121df357fa2455c0a60b16ea4dd6c79423e9ff");
    let header = |data: &[u8]| (u32::from_be_bytes(data[16..20].try_into().unwrap()), u32::from_be_bytes(data[20..24].try_into().unwrap()));
    let (mut got, mut want) = (vec![png(&icon)], vec![Some((32, 32))]);
    for at in 0..icon.len() {
        got.push(png(&icon[..at]));
        want.push((at >= 24).then_some((32, 32)));
        let mut changed = icon.clone();
        changed[at] ^= 0x20;
        got.push(png(&changed));
        want.push(Some(header(&changed)));
    }
    assert_eq!(got, want);
}
