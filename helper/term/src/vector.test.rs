use super::*;
use crate::fixture::{self, Random};

/// The vector loops give what the plain ones give: on every recorded stream's bytes and kitty graphics cases' from every offset (all lengths up
/// to a few vectors), and on cells with special bits at every place.
#[test]
fn vectors_agree_with_plain_loops() {
    let out = |name: &str| fixture::read(&format!("{name}.stream")).into_iter().filter(|record| record.kind == "out").flat_map(|record| record.bytes);
    let mut bytes: Vec<u8> = fixture::STREAMS.iter().flat_map(|name| out(name)).take(1 << 16).chain(out("kitty").take(1 << 14)).collect();
    let mut random = Random(7);
    bytes.extend((0..4096).map(|_| random.below(256) as u8));
    let mut wrong = Vec::new();
    for at in 0..bytes.len() - 70 {
        for length in [0, 1, 15, 16, 17, 31, 33, 64, 70] {
            let slice = &bytes[at..at + length];
            if (ascii(slice), text(slice), string(slice)) != (plain::ascii(slice), plain::text(slice), plain::string(slice)) {
                wrong.push(format!("scan at {at} length {length}"));
            }
            let mut cells = vec![[1u32, 2u32]; length + 3];
            let mut want = cells.clone();
            fill(&mut cells[1..length + 1], slice, 0x0003_0005);
            plain::fill(&mut want[1..length + 1], slice, 0x0003_0005);
            if cells != want {
                wrong.push(format!("fill at {at} length {length}"));
            }
        }
    }
    for length in 0..40 {
        for place in 0..length {
            for (word, bit) in [(0, 1u32 << 31), (1, 1 << 16), (1, 2 << 16), (0, 1 << 30), (1, 1 << 15)] {
                let mut cells = vec![[0x41u32, 0x0000_0007u32]; length];
                cells[place][word] |= bit;
                let mask = [1 << 31, 3 << 16];
                if any(&cells, mask) != plain::any(&cells, mask) || any(&cells[..place], mask) {
                    wrong.push(format!("any: {length} cells, bit {bit:#x} in word {word} of cell {place}"));
                }
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}
