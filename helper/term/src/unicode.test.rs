use super::*;

/// Every code point's properties and every break table entry equal the extract unicode.bin was written from (the
/// generated file is current).
#[test]
fn the_tables_are_the_extract() {
    let Ok(text) = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Vendor/Term/tables/inputs/oracle-tables.txt")) else {
        panic!("the extract is part of the Dispatch tree");
    };
    let (mut want, mut got) = (Vec::new(), Vec::new());
    for line in text.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        match fields[0] {
            "props" => {
                let (start, count) = (fields[1].parse::<u32>().unwrap(), fields[2].parse::<u32>().unwrap());
                want.push((start, count, u16::from_str_radix(fields[3], 16).unwrap()));
                let first = props(start).0;
                let same = (start..start + count).all(|point| props(point).0 == first);
                got.push((start, count, if same { first } else { u16::MAX }));
            }
            "break" => {
                let n: Vec<u32> = fields[1..].iter().map(|field| field.parse().unwrap()).collect();
                let entry = DATA[BREAKS + ((n[0] as usize * CLASSES) + n[1] as usize) * CLASSES + n[2] as usize];
                want.push((n[0] << 16 | n[1] << 8 | n[2], n[3], n[4] as u16));
                got.push((n[0] << 16 | n[1] << 8 | n[2], u32::from(entry & 1), u16::from(entry >> 1)));
            }
            _ => {}
        }
    }
    assert_eq!(got, want);
}

#[test]
fn clusters_join_as_ghostty_joins_them() {
    // Each string's clusters (the break rules walked pair by pair): emoji ZWJ sequences, flags, combining marks, Hangul.
    let clusters = |text: &str| {
        let (mut out, mut state): (Vec<String>, u8) = (Vec::new(), 0);
        for char in text.chars() {
            match out.last_mut() {
                Some(last) if !breaks(last.chars().last().unwrap() as u32, char as u32, &mut state) => last.push(char),
                _ => out.push(char.to_string()),
            }
        }
        out
    };
    assert_eq!(
        ["👨‍👩‍👧", "🇫🇷🇩🇪", "e\u{301}x", "한글", "a\u{200d}b"].map(clusters).to_vec(),
        vec![
            vec!["👨‍👩‍👧".to_string()],
            vec!["🇫🇷".into(), "🇩🇪".into()],
            vec!["e\u{301}".into(), "x".into()],
            vec!["한".into(), "글".into()],
            vec!["a\u{200d}".into(), "b".into()],
        ]
    );
}
