use super::*;

#[test]
fn text() {
    let key = Key([0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0, 1, 2, 3, 4, 5, 0xfe, 0xff]);
    assert_eq!(key.to_string(), "0123456789abcdef000102030405feff");
    assert_eq!(Key::parse("0123456789abcdef000102030405feff"), Some(key));
    for bad in ["", "0123", "0123456789abcdef000102030405feffff", "0123456789abcdef000102030405fefg"] {
        assert_eq!(Key::parse(bad), None, "{bad}");
    }
}

/// Each epoch's key is AES_K(LE32(0) || epoch) and AES_K(LE32(1) || epoch), first halves (RFC 8452 section 4), and
/// distinct epochs give distinct keys.
#[test]
fn epochs() {
    let key = Key(*b"sixteen byte key");
    let aes = Aes128::new(&key.0).unwrap();
    let mut seen = std::collections::HashSet::new();
    for epoch in [0u64, 1, 2, 255, 1 << 40, u64::MAX] {
        let mut blocks = [[0u8; 16]; 2];
        blocks[0][4..12].copy_from_slice(&epoch.to_le_bytes());
        blocks[1][0] = 1;
        blocks[1][4..12].copy_from_slice(&epoch.to_le_bytes());
        aes.encrypt(&mut blocks);
        let derived = key.derive(epoch).unwrap();
        assert_eq!(derived.0, [&blocks[0][..8], &blocks[1][..8]].concat()[..]);
        assert!(seen.insert(derived.0));
    }
}

#[test]
fn padding_is_repeatable_but_separate_for_each_epoch_direction_and_packet() {
    let key = Key(*b"sixteen byte key");
    let mut seen = std::collections::HashSet::new();
    for epoch in [0, 1, u64::MAX] {
        for role in [ssp::transport::Role::Client, ssp::transport::Role::Server] {
            let mut padding = key.padding(epoch, role).unwrap();
            let mut replay = key.padding(epoch, role).unwrap();
            for _ in 0..3 {
                let (mut a, mut b) = ([0; 257], [0; 257]);
                padding.fill(&mut a);
                replay.fill(&mut b);
                assert_eq!(a, b);
                assert!(seen.insert(a));
            }
        }
    }
    assert_eq!(seen.len(), 18);
}
