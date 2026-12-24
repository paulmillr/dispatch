use crate::hash::*;
use messages::sha256;

/// Whole trees agree after each in-place replacement, including the partial last group at every height.
#[test]
fn paths() {
    for count in [1,127,128,129,16384,16385] {
        let mut leaves: Vec<_> = (0..count).map(|i: usize| leaf(&i.to_le_bytes())).collect();
        let mut actual = Tree::new(leaves.clone());
        for index in [0,count/2,count-1] {
            leaves[index] = leaf(&[index.to_le_bytes().as_slice(), &[1]].concat());
            actual.set(&[(index, leaves[index])]);
            assert_eq!(actual, Tree::new(leaves.clone()));
        }
    }
}

/// Ordered membership agrees with the standard sequence after every mutation, including root growth/shrink.
#[test]
fn membership() {
    for count in [0,127,128,129,16384,16385] {
        let mut leaves: Vec<_> = (0..count).map(|i: usize| leaf(&(i as u64).to_le_bytes())).collect();
        let mut actual = Tree::new(leaves.clone());
        for (step,(start,remove,amount)) in [(0,0,129),(1,1,1),(128,1,0),(1,127,0),(1,0,16384)].into_iter().enumerate() {
            let hashes: Vec<_> = (0..amount).map(|i| leaf(&[(step as u64).to_le_bytes(),(i as u64).to_le_bytes()].concat())).collect();
            drop(leaves.splice(start..start+remove,hashes.iter().copied()));
            actual.splice(start..start+remove,&hashes);
            assert_eq!(actual,Tree::new(leaves.clone()));
        }
        for length in [128,0] {
            actual.splice(length..leaves.len(),&[]);
            leaves.truncate(length);
            assert_eq!(actual,Tree::new(leaves.clone()));
        }
    }
}

/// Peer addresses and false replies are legitimate invalid inputs; neither may change the pending walk.
#[test]
fn boundaries() {
    let tree = Tree::new(vec![]);
    assert_eq!([tree.node(Node { level: usize::MAX, index: 0 }),tree.node(Node { level: 1, index: usize::MAX }),tree.node(Node { level: 0, index: 0 })], [None;3]);
    assert_eq!([tree.children(Node { level: 0, index: 0 }),tree.children(Node { level: 1, index: usize::MAX })], [None;2]);
    let mut walk = Walk::new(usize::MAX, [0;8]);
    assert!(matches!(walk.next(&tree),Some(Step::Children { .. })));
    assert!(!walk.accept(&[[0;8];128]));
    let mut walk = Walk::new(0, [0;8]);
    assert!(matches!(walk.next(&tree),Some(Step::Children { .. })));
    assert!(!walk.accept(&[]));
}

#[test]
#[should_panic(expected="hash tree leaf index is in range")]
fn impossible_index() { Tree::new(vec![]).set(&[(0,[0;8])]); }

#[test]
#[should_panic(expected="hash tree splice range is in bounds")]
fn impossible_range() { Tree::new(vec![]).splice(0..1,&[]); }

#[test]
#[should_panic(expected="hash walk has a pending children request")]
fn impossible_reply() { Walk::new(0,[0;8]).accept(&[]); }

#[test]
#[should_panic(expected="hash walk children request was answered")]
fn impossible_next() {
    let mut walk = Walk::new(1,[0;8]);
    let tree = Tree::new(vec![]);
    walk.next(&tree);
    walk.next(&tree);
}

/// Sparse/multi-parent changes agree at every node with an independent portable rebuild.
#[test]
fn levels() {
    for count in [0, 1, 1024, 1025, 16384, 16385] {
        let mut leaves: Vec<_> = (0..count).map(|i: usize| leaf(&i.to_le_bytes())).collect();
        let mut tree = Tree::new(leaves.clone());
        tree.set(&[]);
        for step in 0..3 {
            let mut pairs: Vec<_> = (0..count).rev().filter(|i| i%3 == step).map(|i| (i, leaf(&[i.to_le_bytes().as_slice(), &[step as u8]].concat()))).collect();
            if count > 0 { pairs.extend([(0,[255;8]),(0,leaves[0])]); }
            for (i, hash) in &pairs { leaves[*i] = *hash; }
            tree.set(&pairs);
            tree.set(&pairs);
            let mut expected = vec![leaves.clone()];
            for _ in 0..usize::BITS {
                let children = expected.last().unwrap();
                let hashes = if children.is_empty() { vec![sha256::plain::hash(&[])[..8].try_into().unwrap()] }
                else { children.chunks(FANOUT).map(|children| sha256::plain::hash(children.as_flattened())[..8].try_into().unwrap()).collect::<Vec<Hash>>() };
                let done = hashes.len() == 1;
                expected.push(hashes);
                if done { break; }
            }
            let actual: Vec<Vec<_>> = expected.iter().enumerate().map(|(level, hashes)| (0..hashes.len()).map(|index| tree.node(Node { level, index }).unwrap()).collect()).collect();
            assert_eq!(actual, expected);
        }
    }
}

/// Any splice (inside a group, across groups, the tail cut anywhere with or without new leaves, growth past a level)
/// leaves the tree a rebuild of its leaves gives.
#[test]
fn splices() {
    let mut seed = 1u64;
    let mut below = |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize % (n + 1)
    };
    for count in [0, 1, 127, 128, 129, 300, 16385] {
        let mut leaves: Vec<Hash> = (0..count).map(|i: usize| leaf(&i.to_le_bytes())).collect();
        let mut tree = Tree::new(leaves.clone());
        for step in 0..20usize {
            let start = below(leaves.len());
            let end = if step % 2 == 0 { leaves.len() } else { start + below(leaves.len() - start) };
            let amount = if step % 3 == 0 { 0 } else { below(300) };
            let hashes: Vec<Hash> = (0..amount).map(|i: usize| leaf(&[step.to_le_bytes(), i.to_le_bytes()].concat())).collect();
            drop(leaves.splice(start..end, hashes.iter().copied()));
            tree.splice(start..end, &hashes);
            assert_eq!(tree, Tree::new(leaves.clone()), "count {count} step {step}");
        }
    }
}
