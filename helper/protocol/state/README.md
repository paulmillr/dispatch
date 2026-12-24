# dispatch-protocol-state

The state machine a part (files, git, chat, ...) syncs its states with: a library, no part on the wire. A state is an
ordered list of chunks, each named by its hash, under a hash tree. Pure: no clock of its own (`Resend` takes the
part's), no threads, and no I/O but reading the file a part gives a `Disk` state. Depends on `helper/protocol/messages`
for SHA-256, the ranges type and the shared `state_*` types.

## Chunks

`CHUNK` (1138) is the largest chunk one 1200-byte datagram carries after ssp's outer layer (8-byte header, 16-byte tag,
two 2-byte timestamps) and the chunk's element: a size-prefixed envelope with a part's notification holding a
`state_chunk` (route, object id, index at their largest; the part's and notification's ids below 128). Only `cut` knows
where chunks end. Each chunk carries its own length, so content-defined cut points would change only `cut`.

## Hashes

- `hash::leaf(bytes)` is the first 8 SHA-256 bytes; `hash::check(root)` the first 4.
- `hash::Tree`: groups of at most 128 children, each branch the hash of its children's hashes concatenated. Even empty
  and one-leaf trees have a branch root. `set` and `splice` rehash each affected parent once per level.
- `hash::Walk` compares a remote tree with a local one that stays put meanwhile: it skips matching subtrees and yields a
  request for a node's children or a differing leaf. An answer with a wrong count or digest is refused and the request
  stays.

## Sync

The names in the text are the crate's. The code's comments have each function's details.

**Messages.** The shared generated types (`state_*`); `Command` and `Notify` only gather them for this API. Each names
its state by the object id it is open under on the connection (u32: a deep folder can hold more than 65,536 states
open). The driver routes by it and the state machine never reads it.

- Commands, receiver to sender: `Cancel`; `GetHashes` (root, node); `Have` (root, count, held), the one set that is both
  ack and retransmit request (spec "Ranges/sets"). Its root is that of what the replica holds. Empty means it holds no
  root of the sender's: a request, never an ack.
- Notifications, sender to receiver: `Root` (version, count, root), `Hashes` (node, hashes), `Chunk` (index, data),
  `Gone` (version: the sender has no such state any more).

**Recovery** is the part's choice, the same on both sides: how a receiver gets back what a lost datagram carried.

- `Ask` (pty, mux, files, chat, git: a value sent only when it changes must not stay stale). A send is the root and the
  chunks that changed, and nothing when nothing did.
  - The receiver has no timers. `Replica::reply` is due after a new root, after a hash reply the walk took, and on
    completing: the have-set, or the walk's get_hashes. A complete, unchanged replica sends nothing.
  - The sender keeps a `Resend` beside its state. Until a have-set acknowledges the newest root (or gone), the root goes
    again a wait after the last send: the link's RTO, or 1 s while it measures none (RFC 6298), doubling to at most 60
    s, and back to the first when the receiver is heard. Low-power mode's factor applies after that.
  - A have-set that comes less than a round trip after the last chunk went is not answered: what it lacks may be on the
    way.
  - `Resend::screen` is for a state a person is looking at (a pane). What its receiver lost is sent at once, as soon as
    a have-set shows it, and a receiver holding a mix of screens gets the whole newest one, at most once a round trip.
- `Replace` (stats): every send is a new version, its root and every chunk. The receiver never replies and the sender
  never resends; the next send replaces a lost one.

**Sender.** `State::send(object, bytes, recovery)` gives what to send unasked, each fitting one datagram.

- `State::set` keeps unchanged chunks with their hashes, bumps the version and returns the positions that changed.
  Version 0 is a state never set.
- `State::new(version, bytes)` is a state built again (after a restart, or by a sender that keeps none between reads).
  Its version comes from one counter of the sender's, so a receiver sees it grow.
- `answer(&command)` gives a reply or the positions to stream; the driver sends the root before streamed chunks. A
  have-set gets the root back with the chunks it lacks of the current count, so opening a state is one round trip. An
  ack gets nothing. A get_hashes that names another root gets the root.
- `Disk` is a state on disk (file contents of any size): it keeps only its version and hash tree. It hashes the file in
  one pass and reads each chunk when it is sent. A chunk that no longer holds what was hashed reads as none: the file
  changed, send it again. Its sends and answers are `State`'s for the same bytes.

**Receiver.** `Replica::apply(notify)` takes notifications in any order, lost or doubled. It returns true when the
replica became complete at a version it did not hold before.

- An older or repeated `Root` or `Gone` changes nothing.
- A replica started from what is held (`Replica::from`: an earlier state, a cached file) treats its chunks as candidates
  and is nothing until a root comes. On a new root chunks stay at their index as candidates. With no holes left and the
  root still different, the walk finds exactly the chunks that differ. They become holes with the sender's hashes, and a
  chunk fills a hole only with that hash.
- A chunk that comes when it cannot be placed (before its root, during a walk) is kept, the last per index, and used if
  it matches later.
- A root's count costs nothing until its chunks come: a broken count from a peer allocates nothing.

**Stores.** A replica keeps its chunks in memory or in a file (`Cached`: chunk i at offset i × `CHUNK`, so file contents
never sit in memory).

- After a restart the partial file's chunks are hashed in one pass and are candidates. Complete, the file holds exactly
  the sender's bytes, and the tree is the only check.
- A store can fail (disk full). The replica then takes and asks nothing, `failed()` says why, and the part drops it.
- A file parks out-of-order chunks up to 8 MiB beyond the contiguous ones and hashes them into the tree once the gap
  closes. More distant chunks compete for one tree group of in-memory spares, where the highest index goes first. What
  was dropped is asked for again through the have-set.
- Every chunk before the announced tail is full-sized. A short tail that comes before its root waits in memory. A state
  that grew past a partial tail drops it and asks for the full chunk.
- Writes check the volume's free space and leave a 64 MiB reserve.

**`Table<K>`** is the receiving side of one connection (spec "Files stream": a tree of state machines, synced
recursively): every open state under an object id the table picks, with its key and replica.

- An id comes back only after all others did. Ids belong to the connection, whatever part a key is of.
- `Table::new(children)`: `children(key, state)` names the keys a complete value has open, each with the root it names
  or none (a directory's entries, a chat listing's blocks). A value complete at a new version opens what it names and
  closes what it no longer does, with what that opened.
- Changes come back as `Change::Open(id, key)` and `Change::Close(id)`, which the part maps to its own commands. `rekey`
  keeps the id and the replica ("opening an object id already open replaces its key").

`link` is a seeded lossy link for the tests of every part synced with this crate.

## Limits

- One get_hashes in flight: a walk costs a round trip per differing inner node. A fresh download never walks unless a
  chunk came wrong.
- The walk starts only once no holes are left: a state that grew and changed inside takes two rounds.
- Candidates are matched by position: shifted chunks are fetched again.
- A chunk kept before its root is placed by position at the next root. If it was a late one from an older state, the
  walk finds it and it is fetched again. Kept chunks past the next root's count are dropped.
- A sender restart is a new session: the driver starts its replicas over from what they hold.
- The ack is matched by root: a have-set about an older version with the same bytes acknowledges the newest.
- A push lost whole on a replica that missed nothing else costs one wait; a lost walk step or need set one more each.

## Tests

`cargo test`: random states and edits over links that lose, double, reorder and corrupt, in both recovery modes and both
stores. Every completed state is one the sender had, never an older one, and nothing goes either way once all is
acknowledged. An allocator bounds the memory of large files.

## A part's definitions

A part that syncs its states with this library declares, in its own JSON (`<part>` its name), what its sender and
receiver exchange, each carrying the shared type as is:

- notifications `<part>.root` (`state_root`), `<part>.chunk` (`state_chunk`), `<part>.gone` (`state_gone`),
  `<part>.hashes` (`state_hashes`, the answer to get_hashes); `<part>.progress` (`state_progress`) if it shows one;
- commands, for a receiver that lacks something: `<part>.have` (`state_have_params`), `<part>.get_hashes`
  (`state_get_hashes_params`), `<part>.cancel` (`state_cancel_params`);
- its open (key and a u32 `object`) and close.

Its code maps `Notify` and `Command` to and from those, one arm each.
