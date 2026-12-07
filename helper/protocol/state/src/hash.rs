//! Ordered SHA-256 hash trees over a state's chunk hashes (README "Hashes"): the tree, and the walk that finds where a
//! remote tree differs.

use messages::sha256;
use std::ops::Range;

/// The first eight digest bytes, in their original order.
pub type Hash = [u8;8];
pub const FANOUT: usize = 128;

pub fn leaf(bytes: &[u8]) -> Hash { sha256::hash(bytes)[..8].try_into().expect("tree hash is eight bytes") }
pub fn check(hash: Hash) -> [u8;4] { hash[..4].try_into().expect("container check is four bytes") }

fn shape(mut count: usize) -> Vec<usize> {
    let mut widths = vec![count];
    for _ in 0..usize::BITS {
        count = count.div_ceil(FANOUT).max(1);
        widths.push(count);
        if count == 1 { return widths; }
    }
    unreachable!("hash tree shape reaches a root");
}

/// Level0 is the leaves; every level above groups at most128 consecutive nodes of the level below.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Node { pub level: usize, pub index: usize }

/// The current container. Ordered mutations reuse unchanged groups; set rehashes one path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tree { levels: Vec<Vec<Hash>> }

impl Tree {
    pub fn new(leaves: Vec<Hash>) -> Self {
        let mut tree = Self { levels: vec![leaves] };
        tree.update(0..tree.len());
        tree
    }

    pub fn len(&self) -> usize { self.levels[0].len() }
    pub fn root(&self) -> Hash { self.levels.last().expect("hash tree has a root level")[0] }

    /// Invalid addresses from a peer return None.
    pub fn node(&self, node: Node) -> Option<Hash> { self.levels.get(node.level)?.get(node.index).copied() }
    pub fn children(&self, node: Node) -> Option<&[Hash]> {
        self.node(node)?;
        let children = self.levels.get(node.level.checked_sub(1)?)?;
        let start = node.index*FANOUT;
        Some(&children[start..start.saturating_add(FANOUT).min(children.len())])
    }

    /// Replace a sparse set of leaves, then hash each affected parent once per level.
    pub fn set(&mut self, hashes: &[(usize,Hash)]) {
        let mut changed = Vec::new();
        for &(index,hash) in hashes {
            assert!(index < self.len(),"hash tree leaf index is in range");
            if self.levels[0][index] != hash {
                self.levels[0][index] = hash;
                changed.push(index);
            }
        }
        changed.sort_unstable();
        changed.dedup();
        if !changed.is_empty() { self.update(changed); }
    }

    /// Replace, insert or remove one ordered interval. Appending/truncating preserves unchanged prefix hashes.
    pub fn splice(&mut self, range: Range<usize>, hashes: &[Hash]) {
        assert!(range.start <= range.end && range.end <= self.len(),"hash tree splice range is in bounds");
        if self.levels[0][range.clone()] == *hashes { return; }
        let (old,start) = (self.len(),range.start);
        drop(self.levels[0].splice(range,hashes.iter().copied()));
        // A cut tail still names `start`: update clamps it to the group the cut ended in, which lost children.
        self.update(start..if old == self.len() { start+hashes.len() } else { self.len().max(start+1) });
    }

    fn update(&mut self, changed: impl IntoIterator<Item=usize>) {
        let widths = shape(self.len());
        self.levels.resize_with(widths.len(),Vec::new);
        let mut nodes = changed.into_iter().fold(Vec::new(), |mut nodes,index| {
            let parent = index/FANOUT;
            if nodes.last() != Some(&parent) { nodes.push(parent); }
            nodes
        });
        if nodes.is_empty() { nodes.push(0); }
        for (level,width) in widths.into_iter().enumerate().skip(1) {
            for node in &mut nodes { *node = (*node).min(width-1); }
            nodes.dedup();
            assert!((self.levels[level].len()..width).all(|index| nodes.binary_search(&index).is_ok()),"hash tree update covers new nodes");
            self.levels[level].resize(width,[0;8]);
            let bytes: Vec<_> = nodes.iter().map(|&index| self.children(Node { level,index }).expect("hash tree path has children").as_flattened()).collect();
            let mut hashes = vec![[0;32]; nodes.len()];
            sha256::batch(&bytes,&mut hashes);
            for (&index,hash) in nodes.iter().zip(hashes) {
                self.levels[level][index] = hash[..8].try_into().expect("tree hash is eight bytes");
            }
            for node in &mut nodes { *node /= FANOUT; }
            nodes.dedup();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Children { node: Node, hash: Hash },
    Leaf { index: usize, hash: Hash },
}

/// A remote tree walk. Keep the remote leaf count for truncation and the local tree stable during comparison.
#[derive(Clone, Debug)]
pub struct Walk {
    widths: Vec<usize>,
    pending: Vec<(Node,Hash)>,
    waiting: Option<(Node,Hash)>,
}

impl Walk {
    pub fn new(count: usize, root: Hash) -> Self {
        let widths = shape(count);
        let pending = vec![(Node { level: widths.len()-1,index: 0 },root)];
        Self { widths,pending,waiting: None }
    }

    pub fn next(&mut self, local: &Tree) -> Option<Step> {
        assert!(self.waiting.is_none(),"hash walk children request was answered");
        for (node,hash) in std::iter::from_fn(|| self.pending.pop()) {
            if local.node(node) == Some(hash) { continue; }
            if node.level == 0 { return Some(Step::Leaf { index: node.index,hash }); }
            self.waiting = Some((node,hash));
            return Some(Step::Children { node,hash });
        }
        None
    }

    /// Refuse a wrong count or digest without changing the outstanding request. Addresses/counts came from shape.
    pub fn accept(&mut self, hashes: &[Hash]) -> bool {
        let (node,want) = self.waiting.expect("hash walk has a pending children request");
        let start = node.index*FANOUT;
        let count = (self.widths[node.level-1]-start).min(FANOUT);
        if hashes.len() != count || leaf(hashes.as_flattened()) != want { return false; }
        self.pending.extend(hashes.iter().enumerate().rev().map(|(i,hash)| (Node { level: node.level-1,index: start+i },*hash)));
        self.waiting = None;
        true
    }
}
