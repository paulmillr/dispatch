use crate::sha256::{self, Hash};

/// FIPS 180-2: empty, one block, two blocks and a million `a`.
#[test]
fn fingerprints() {
    let data: Vec<&[u8]> = vec![b"", b"abc", b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq", &[b'a'; 1_000_000]];
    let expected = [
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
    ].map(|text| std::array::from_fn(|i| u8::from_str_radix(&text[i*2..i*2+2], 16).unwrap()));
    assert_eq!(data.iter().map(|data| sha256::plain::hash(data)).collect::<Vec<_>>(), expected);
    assert_eq!(data.iter().map(|data| sha256::hash(data)).collect::<Vec<_>>(), expected);
    let mut out = [[0; 32]; 4];
    sha256::batch(&data, &mut out);
    assert_eq!(out, expected);
}

/// Every padding position, mixed lengths, order, empty/full/remainder SIMD groups and repeated inputs.
#[test]
fn batches() {
    let bytes = include_bytes!("../versions/1.json");
    let data: Vec<&[u8]> = (0..=1024).map(|n| &bytes[..n]).collect();
    let expected: Vec<Hash> = data.iter().map(|data| sha256::plain::hash(data)).collect();
    assert_eq!(data.iter().map(|data| sha256::hash(data)).collect::<Vec<_>>(), expected);
    let mut out = vec![[0; 32]; data.len()];
    sha256::batch(&data, &mut out);
    assert_eq!(out, expected);
    for n in 0..=33 {
        let data: Vec<_> = (0..n).map(|i| data[(i*127+n*17)%data.len()]).collect();
        let expected: Vec<_> = data.iter().map(|data| sha256::plain::hash(data)).collect();
        let mut out = vec![[0; 32]; n];
        sha256::batch(&data, &mut out);
        assert_eq!(out, expected);
    }
    for n in [0, 1, 55, 56, 63, 64, 65, 127, 128, 129, 1024, bytes.len()] {
        let data = [&bytes[..n]; 17];
        let expected = [sha256::plain::hash(&bytes[..n]); 17];
        let mut out = [[0; 32]; 17];
        sha256::batch(&data, &mut out);
        assert_eq!(out, expected);
    }
}

#[test]
fn sha_paths() {
    let bytes: Vec<_> = (0..400).map(|i| (i%251) as u8).collect();
    let wrong: Vec<_> = (0..=bytes.len()).filter(|n| sha256::hash(&bytes[..*n]) != sha256::plain::hash(&bytes[..*n])).collect();
    assert_eq!(wrong, Vec::<usize>::new());
}

/// Independent Python hashlib vectors, every two-piece cut and repeated block-crossing updates.
#[test]
fn sha_streams() {
    for line in include_str!("../fixtures/sha256.tsv").lines().filter(|line| !line.starts_with('#')) {
        let (length, hex) = line.split_once('\t').unwrap();
        let length: usize = length.parse().unwrap();
        let bytes: Vec<_> = (0..length).map(|i| (i % 251) as u8).collect();
        let expected: sha256::Hash = std::array::from_fn(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap());
        let mut results = vec![sha256::hash(&bytes), sha256::plain::hash(&bytes)];
        for cut in 0..=length {
            for mut state in [sha256::State::new(), sha256::State::plain()] {
                state.update(&bytes[..cut]);
                state.update(&[]);
                state.update(&bytes[cut..]);
                results.push(state.finish());
            }
        }
        for size in [1, 7, 55, 64, 65, 257] {
            for mut state in [sha256::State::new(), sha256::State::plain()] {
                for chunk in bytes.chunks(size) { state.update(chunk); state.update(&[]); }
                results.push(state.finish());
            }
        }
        assert_eq!(results, vec![expected; results.len()], "length {length}");
    }
}

/// A saved digest checkpoint is independent: one branch ends here, the other continues to the same full input.
#[test]
fn sha_checkpoints() {
    let vectors: Vec<(usize, sha256::Hash)> = include_str!("../fixtures/sha256.tsv").lines().filter(|line| !line.starts_with('#')).map(|line| {
        let (length, hex) = line.split_once('\t').unwrap();
        (length.parse().unwrap(), std::array::from_fn(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap()))
    }).collect();
    let &(length, full) = vectors.last().unwrap();
    let bytes: Vec<_> = (0..length).map(|i| (i % 251) as u8).collect();
    let (mut actual, mut expected) = (Vec::new(), Vec::new());
    for (length, hash) in vectors {
        for mut prefix in [sha256::State::new(), sha256::State::plain()] {
            prefix.update(&bytes[..length]);
            let mut branch = prefix.clone();
            branch.update(&bytes[length..]);
            actual.push((prefix.finish(), branch.finish()));
            expected.push((hash, full));
        }
    }
    assert_eq!(actual, expected);
}
