//! Files (README.md): a file is a `state::State` over its bytes, a directory listing one over its encoded
//! `FilesListing`; both sync with the generic state machine as they are. A listing names its children by path only; on
//! the receiving side a deep directory has what it lists open too (`children`, for the connection's `state::Table`), so
//! a folder syncs recursively and a refresh moves only the states, and within them the chunks, that changed. No I/O.

use messages::api::command::Files;
use messages::api::notify;
use messages::api::{FilesCloseParams, FilesKind, FilesListing, FilesOpenParams};
use state::hash::Hash;
use state::{Change, State};
pub use state;

/// A path as the names below the host's root (empty: the root itself): nothing to join, split or escape.
pub type Path = Vec<Vec<u8>>;

/// What files.open names: a path, and whether it is a deep directory (what its listing names opens too).
pub type Key = (Path, bool);

/// The files commands to send (opens and closes).
pub type Commands = Vec<Files>;

/// A path on the wire: raw native path bytes, absolute.
pub fn wire(path: &[Vec<u8>]) -> Vec<u8> {
    [b"/".as_slice(), &path.join(&b'/')].concat()
}

/// Names readdir can return (each one path component), in bytewise order, each once.
fn valid(listing: &FilesListing) -> bool {
    let component = |name: &[u8]| !matches!(name, b"" | b"." | b"..") && !name.contains(&b'/') && !name.contains(&0);
    listing.entries.iter().all(|entry| component(&entry.name)) && listing.entries.windows(2).all(|pair| pair[0].name < pair[1].name)
}

/// A listing's state bytes. Changing an entry in place changes only the chunks its bytes lie in; adding or removing one
/// shifts what follows, like an insert into a file.
pub fn encode(listing: &FilesListing) -> Vec<u8> {
    assert!(valid(listing), "a listing's names are path components in bytewise order, each once");
    listing.encoded()
}

/// None for bytes no listing encodes to (a broken sender): malformed, or names `encode` refuses.
pub fn decode(bytes: &[u8]) -> Option<FilesListing> {
    FilesListing::decode(bytes).filter(valid)
}

/// What a deep directory's complete listing has open: what it lists that has content, directories deep, files and
/// symlinks (a symlink's state is its target). A malformed listing (a broken sender) names none; a kind this version
/// doesn't know has no state. For the connection's `state::Table`, which opens and closes them.
pub fn children((path, deep): &Key, state: &State) -> Vec<(Key, Option<Hash>)> {
    if !deep { return Vec::new() }
    let listed = decode(&state.bytes()).unwrap_or_default().entries.into_iter();
    let listed = listed.filter(|entry| matches!(entry.kind, FilesKind::FILE | FilesKind::DIRECTORY | FilesKind::SYMLINK));
    listed.map(|entry| (([path, std::slice::from_ref(&entry.name)].concat(), entry.kind == FilesKind::DIRECTORY), None)).collect()
}

/// The files command a table change is: files.open (again for an id open: its new path or deep), files.close.
pub fn command(change: Change<Key>) -> Files {
    match change {
        Change::Open(object, (path, deep)) => Files::Open(FilesOpenParams { object, path: wire(&path), deep }),
        Change::Close(object) => Files::Close(FilesCloseParams { object }),
    }
}

/// A listing state's pieces and recovery replies, as this part's own notifications.
pub fn carry(value: state::Notify) -> notify::Files {
    match value {
        state::Notify::Root(n) => notify::Files::Root(n),
        state::Notify::Chunk(n) => notify::Files::Chunk(n),
        state::Notify::Hashes(n) => notify::Files::Hashes(n),
        state::Notify::Gone(n) => notify::Files::Gone(n),
    }
}

/// A piece of a listing state; whole notifications pass as they are.
pub fn carried(value: notify::Files) -> Result<state::Notify, notify::Files> {
    match value {
        notify::Files::Root(n) => Ok(state::Notify::Root(n)),
        notify::Files::Chunk(n) => Ok(state::Notify::Chunk(n)),
        notify::Files::Hashes(n) => Ok(state::Notify::Hashes(n)),
        notify::Files::Gone(n) => Ok(state::Notify::Gone(n)),
        whole => Err(whole),
    }
}

/// What this part asks for after a lost push or chunk, using the shared state's types as is.
pub fn request(value: state::Command) -> Files {
    match value {
        state::Command::Have(c) => Files::Have(c),
        state::Command::GetHashes(c) => Files::GetHashes(c),
        state::Command::Cancel(c) => Files::Cancel(c),
    }
}

/// A listing state's recovery request; other commands are this part's ordinary work.
pub fn requested(value: Files) -> Result<state::Command, Files> {
    match value {
        Files::Have(c) => Ok(state::Command::Have(c)),
        Files::GetHashes(c) => Ok(state::Command::GetHashes(c)),
        Files::Cancel(c) => Ok(state::Command::Cancel(c)),
        other => Err(other),
    }
}

#[cfg(test)]
#[path = "lib.test.rs"]
mod tests;
