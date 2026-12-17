//! Native subscriptions and coalesced invalidations for the directories an object holds open.
use super::observe;
use messages::api;
use std::{collections::{BTreeMap, BTreeSet}, io, os::unix::ffi::OsStrExt, path::Path};

type Below = Vec<Vec<u8>>;
/// The most subdirectories of one listed directory watched (each a watch of the helper's: crate::watch `WATCHES`):
/// changes inside the others show at the next read of their parent the app asks for.
const CHILDREN: usize = 256;
struct Directory {
    token: u64,
    children: BTreeMap<Vec<u8>,u64>,
    dirty: bool,
    pending: bool,
}

/// The home's folders macOS guards as a whole, and those whose every child it guards on its own (the app's
/// Dispatch/Files/ProtectedFolders.swift): opening one, even for a watch (O_EVTONLY), raises the consent prompt and blocks
/// the opening thread, this helper's reactor, until it is answered.
const GUARDED: [&str; 5] = ["Desktop", "Documents", "Downloads", "Library/Mobile Documents", "Pictures/Photos Library.photoslibrary"];
const GUARDED_PARENTS: [&str; 3] = ["Library/CloudStorage", "Library/Containers", "Library/Group Containers"];

/// Whether `path` is one of this Mac's guarded places: a subdirectory listed there is not watched (its listing, which the
/// user asks for by opening it, is what asks). Never elsewhere: nothing else prompts.
pub(crate) fn guarded(path: &Path, home: &Path) -> bool {
    if !cfg!(target_os = "macos") { return false }
    // The data volume's own path for a home folder is the same folder.
    let path = path.strip_prefix("/System/Volumes/Data").map_or_else(|_| path.to_path_buf(), |p| Path::new("/").join(p));
    GUARDED.iter().any(|folder| path == home.join(folder))
        || path.parent().is_some_and(|parent| parent == Path::new("/Volumes") || GUARDED_PARENTS.iter().any(|folder| parent == home.join(folder)))
}

pub struct Watch { helper: observe::Shared, home: std::path::PathBuf, directories: BTreeMap<Below,Directory> }
impl Watch {
    /// `home`: the account's (Helper::home), against which the guarded places are found.
    pub fn new(helper: observe::Shared, home: std::path::PathBuf) -> Self { Self { helper,home,directories:BTreeMap::new() } }

    /// Subscribe before reading; a second invalidation during that read waits for its completion.
    pub fn begin(&mut self, below: &Below, path: &Path) -> io::Result<bool> {
        if !self.directories.contains_key(below) {
            let token = self.helper.borrow_mut().watch(&std::path::absolute(path)?,false)?;
            self.directories.insert(below.clone(),Directory { token,children:BTreeMap::new(),dirty:true,pending:false });
        }
        let directory = self.directories.get_mut(below).unwrap();
        if directory.pending { directory.dirty=true;return Ok(false) }
        directory.pending=true;directory.dirty=false;
        Ok(true)
    }

    /// Complete this read, keeping invalidations received during it and retiring removed directory subtrees.
    pub fn finish(&mut self, below: &Below, path: &Path, listing: Option<&api::FilesListing>) {
        let directory = self.directories.get_mut(below).expect("a listing was subscribed before its read");
        directory.pending=false;
        let Some(listing) = listing else { return };
        let entries = listing.entries.iter().filter(|e|e.kind == api::FilesKind::DIRECTORY).map(|e|e.name.as_slice()).collect::<BTreeSet<_>>();
        directory.children.retain(|name,token| {
            if entries.contains(name.as_slice()) { true } else { self.helper.borrow_mut().unwatch(*token); false }
        });
        for name in &entries {
            if !directory.children.contains_key(*name) && directory.children.len() < CHILDREN {
                let child = path.join(std::ffi::OsStr::from_bytes(name));
                // Listing `~` must not ask for Desktop, Documents and Downloads, nor hold the helper while it asks.
                if guarded(&child, &self.home) { continue }
                match self.helper.borrow_mut().watch(&child,false) {
                    Ok(token) => {
                        directory.children.insert(name.to_vec(),token);
                        // Changes before the child subscription must be included in a following parent read.
                        directory.dirty=true;
                    }
                    // A child it cannot watch (no access) ends alone: its own listing says so, its parent's still comes.
                    Err(error) => note!("dispatch-helper: a files watch ended: {error}"),
                }
            }
        }
        let gone = self.directories.keys().filter(|key|key.starts_with(below) && key.len() > below.len()
            && !entries.contains(key[below.len()].as_slice())).cloned().collect::<Vec<_>>();
        for key in gone { self.remove(&key); }
    }

    pub fn invalidate(&mut self, tokens: &BTreeSet<u64>) {
        for directory in self.directories.values_mut() {
            directory.dirty |= tokens.contains(&directory.token) || directory.children.values().any(|token|tokens.contains(token));
        }
    }

    pub fn ready(&self) -> Vec<Below> { self.directories.iter().filter(|(_,d)|d.dirty && !d.pending).map(|(key,_)|key.clone()).collect() }
    pub fn token(&self, below: &Below) -> Option<u64> { self.directories.get(below).map(|d|d.token) }

    pub fn reopen(&mut self, deep: bool) {
        let keys = self.directories.keys().filter(|key|!deep && !key.is_empty()).cloned().collect::<Vec<_>>();
        for key in keys { self.remove(&key); }
        for directory in self.directories.values_mut() { directory.pending=false;directory.dirty=true; }
    }

    fn remove(&mut self, below: &Below) {
        if let Some(directory) = self.directories.remove(below) {
            self.helper.borrow_mut().unwatch(directory.token);
            for token in directory.children.into_values() { self.helper.borrow_mut().unwatch(token); }
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let keys = self.directories.keys().cloned().collect::<Vec<_>>();
        for key in keys { self.remove(&key); }
    }
}

#[cfg(test)]
#[path = "watch.test.rs"]
mod tests;
