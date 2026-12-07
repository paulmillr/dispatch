# dispatch-protocol-state

The state machine a part (files, git, chat, ...) syncs its states with: a library, no part on the wire. A state is an
ordered list of chunks, each named by its hash, under a hash tree. Pure: no clock of its own (`Resend` takes the
part's), no threads, and no I/O but reading the file a part gives a `Disk` state. Depends on
`helper/protocol/messages` for SHA-256, the ranges type and the shared `state_*` types.

## Chunks

`CHUNK` (1138) is the largest chunk one 1200-byte datagram carries after ssp's outer layer (8-byte header, 16-byte tag,
two 2-byte timestamps) and the chunk's element: a size-prefixed envelope with a part's notification holding a `state_chunk` (route,
object id, index at their largest; the part's and notification's ids below 128). Only `cut` knows where chunks end; each chunk carries its own length, so content-defined cut points change only `cut`.

## Hashes

`hash::leaf(bytes)` is the first 8 SHA-256 bytes; `hash::check(root)` the first 4. `hash::Tree::new(leaves)` builds
the tree: groups of at most 128 children, each branch the hash of its children's hashes concatenated; even empty and
one-leaf trees have a branch root. `set(&[(index, hash)])` replaces sparse leaves and hashes each affected parent once
per level; `splice(range, hashes)` replaces, inserts or removes an interval. `hash::Walk::new(count, root)` compares a
remote tree against a local one that stays put meanwhile: `next(&tree)` skips matching subtrees and yields a request
for a node's children or a differing leaf; `accept(&hashes)` answers the request (false: wrong count or digest, the
request stays).

## Sync

- A part sends a value: `State::send(object, bytes, recovery)` gives what to send for it unasked, each fitting one
  datagram, which the part carries as its own `<part>.root` / `<part>.chunk`. A part receives one: `Replica::apply`
  says when it is complete (`state()`, its value `bytes()`); `reply` is what to send back, as the part's own command.
- `Recovery`, the part's choice for both sides: how a receiver gets back what a lost datagram carried.
  - `Ask` (pty, mux, files, chat, git: a value sent only when it changes must not stay stale): a send is the root and
    the chunks that changed, nothing when nothing did. The have-set (spec "Ranges/sets") is the ack and the retransmit
    request at once. Receiver, `Replica::reply(object)` after what arrived (best once per batch): due after a root
    (new: the have-set, its chunks may be on the way; the one it holds: the walk's get_hashes, else the have-set), a
    hash reply the walk took, and completing (the have-set naming the sender's root with every chunk: the ack).
    Nothing else, no timers: a complete, unchanged replica sends nothing. Sender, `Resend` beside its `State`/`Disk`:
    `sent(&notify, now)` for all it sends, `heard(&command, now)` before answering (false: don't), `poll(now)` (true:
    send `announce` again), `deadline()` to wake. Until a have-set acknowledges the newest root, the root goes again
    a wait after the last send: the link's RTO (`rto`) if it measures one, else 1 s (RFC 6298), doubling, at most
    60 s, back to the first when the receiver is heard. The have-set that answers it names what is missing; one less
    than a round trip after the last chunk went is not answered (what it lacks may be on the way).
  - `Replace` (stats: "stale stats never retransmitted"): every send is a new version, its root and every chunk. The
    receiver never replies, the sender never resends; the next send replaces a lost one.
- A state on disk (spec "Files stream": "actual state is on disk"; file contents of any size): `Disk` keeps only its
  version and hash tree. `Disk::send(file, recovery)` hashes the file in one pass (`FANOUT` chunks a read) and keeps
  it; none: nothing to send (Ask, unchanged); else its root (`announce`), then the positions given, each read when sent:
  `chunk(object, index)`, none when the file no longer holds what was hashed (changed since: send it again).
  `answer(&command)` as `State`'s. The sends and answers are `State`'s for the same bytes.
- A replica keeps its chunks in a `Store`: memory (`Vec<Vec<u8>>`, the default: `Replica`, `State`) or a file
  (`Cached`: chunk i at offset i × CHUNK; file contents, also between helpers on ssh's pipe, never sit in memory).
  `Replica::from(Cached::open(file)?)` starts a download from an empty file, or after a restart from the partial file:
  its chunks are hashed in one pass and are candidates, a walk finds the wrong ones. Complete, the file holds exactly
  the sender's bytes; the tree is the only check. A store's `chunk(index)`, `put(index, data)` (at most one past the
  last) and `truncate(count)` can fail (disk full): the replica then takes and asks nothing, `failed()` says why, and
  the part drops it. A chunk that comes past the ones held (a hole before it: a lost or late one) is kept, never
  dropped: a store that can (`Store::park`: a file writes it at its offset, its bytes never in memory) parks it, and it
  is hashed into the tree once the ones before it are in; the have set then names only what was lost. Other spares (a
  memory store's, chunks during a walk) are kept in memory up to `Store::SPARES`: unbounded in memory, one tree group
  (`FANOUT` chunks) for a file, the highest index going on overflow, after the chunks in order are taken.
- Sender: `State::set(bytes)` cuts, keeps unchanged chunks and their hashes, bumps the version (also on the first set:
  version 0 is a state never set) and returns the positions that changed, to push after the root unasked.
  `State::new(version, bytes)` is a state built again (a sender that keeps none between reads, or restarted): its
  version comes from one counter of the sender's, so a receiver sees it grow. `bytes()` is the state's bytes.
  `answer(&command)` gives a reply or the positions to stream; the driver sends the root before streamed chunks. A
  have/need set gets the root back, with the chunks it lacks of the current count, whatever state it was about:
  opening a state is one round trip. The ack (the current root, every chunk) gets nothing. A get_hashes naming another
  root gets the root. What was acknowledged is `Resend`'s, kept by the part.
- The messages are the shared generated types (messages/api/1.json, `state_*`); `Command` and `Notify` only gather
  them for this API. A part that syncs with this library carries each in a command or notification of its own (see
  "A part's definitions"). Each names its state by the object id it is open under on the connection (u32: a deep
  folder can hold more than 65,536 states open); the driver routes by it (`Object::object`), the state machine never
  reads it, and what it sends takes it as an argument.
- Commands (receiver to sender): `Cancel`; `GetHashes` (root, node); `Have` (root, count, held), the one set that is
  both ack and retransmit request (the ranges encoding sends the set or its complement, whichever is smaller). Its
  root is that of what the replica holds (the sender's once complete); empty while it holds no root of the sender's
  (fresh, gone): a request, never an ack.
- Notifications (sender to receiver): `Root` (version, count, root), `Hashes` (node, hashes), `Chunk` (index, data),
  `Gone` (version: the sender has no such state: deleted, closed; at a version of its counter). `announce(object)` is
  the root; `push(object, runs)` the root, then those chunks (what a change pushes, or an answer streams).
- Receiver: `Replica::apply(notify)` takes them in any order, lost or doubled; it returns true when the replica became
  complete at a version it did not hold complete before (its root is the sender's). An older or repeated `Root` or
  `Gone` changes nothing. A fresh replica, or one from a state held before (`Replica::from(state)`, a cached file:
  its chunks are candidates), is nothing until a root comes. On a new `Root` the chunks it holds stay at their index as
  candidates: with no holes left and the root still different, `ask()` walks the tree to exactly the chunks that differ,
  which become holes with the sender's hashes; a chunk then fills a hole only with that hash. A chunk that comes when
  it cannot be placed (before its root: a reordered push; during a walk) is kept, the last per index: the next root
  takes it, a hole the walk marks takes it if the hash matches. A root's count costs nothing until its chunks come: the
  state grows past its end only by chunks that came, in order (a broken count from a peer allocates nothing).
  `have(object)` is the set (for a fresh replica, the request for the state, sent once when it opens), `ask(object)`
  the walk's get_hashes (`reply` picks between them), `progress()` (held, count), `gone()`.
- `Table<K>`: the receiving side of one connection (spec "Files stream": a tree of state machines, synced
  recursively). Every state open on it under an object id the table picks (one past the last given, so an id comes
  back only after all others did; ids belong to the connection, whatever part a key is of), with its key (the part's
  open without the id) and replica. `Table::new(children)`: `children(key, state)` names the keys a complete value has
  open, each with the root it names or none (a deep directory's entries; a chat listing's blocks and records by
  root). `open(key, from, pin)` (the caller's, until `close(key)`; `pin`: the root wanted, or none), `rekey(old, new)`
  (same id and replica: "opening an object id already open replaces its key"), `close` and `apply(notify)` (routed by
  its object; a value complete at a new version opens what it names and closes what it no longer does, with what that
  opened) return `Change::Open(id, key)` / `Change::Close(id)`: the part maps them to its own commands (files.open,
  chat.open, ...). `reply()`: each replica's `reply`. `ask()`: for each state not complete, the get_hashes or the
  have set (opening). A complete state sends nothing more: a newer listing is its sender's to resend. `state(key)`,
  `key(id)`, `iter()`.
- `link`: a seeded lossy link (`Rng`, `Link::carry`, `spoil`) for the tests of every part synced with this crate.

## Limits

- One get_hashes in flight (the walk is the conformance-checked one): a walk costs a round trip per differing inner
  node. A fresh download never walks unless a chunk came wrong.
- The walk starts only once no holes are left: a state that grew and changed inside takes two rounds.
- Candidates are matched by position: shifted chunks (content-defined cuts) would be fetched again until held chunks
  are also looked up by hash.
- A chunk kept before its root is placed by position at the next root; if it was a late one from an older state, the
  walk finds it and it is fetched again. Kept chunks past the next root's count are dropped.
- A sender restart is a new session: the driver starts its replicas over from what they hold (`Replica::from`).
- The ack is matched by root: a have-set about an older version with the same bytes acknowledges the newest (the
  bytes are the same). A version in `state_have_params` would make it exact.
- A push lost whole on a replica that missed nothing else costs one wait; a lost walk step or need set one more each.

## Tests

`cargo test`: a 64 MiB download into a file holding at most a 16th of it on the heap, ending with the sender's root read
back from disk; a replica over a file doing exactly what one in memory does over lossy links; a push of 300 chunks with
its root last keeping 128 waiting, the rest fetched by the have set; a restart from a partial file (one chunk spoiled on
disk) for a newer, shorter state fetching exactly the chunks that differ; a sparse file of 1 GiB sent from disk holding
at most a 64th of it on the heap (a test allocator counts), its root that of its chunks' hashes; a file's versions sent
from disk in both modes are what `State` sends for the same bytes, and reach a receiver over lossy links; a chunk
changed under the sender reads as none; two objects' values read each round over clean and lossy links in both
recovery modes (Ask: the receiver only replies, the sender resends until acknowledged; Replace: nothing goes up) give
back only states the sender had at that version, in growing versions, ending at the newest value, and once all is
acknowledged nothing goes either way; a push lost whole recovered by the sender's resend with no timer at the
receiver (the whole exchange); a push to a replica replying per notification sends each chunk once; what a send gives
in each mode; seeded random states and edits over a link that loses,
doubles, reorders and corrupts, the sender changing midway, building its state again or announcing only on a change
(converges to the sender's exact state; every state completed on the way is one the sender had, never older); a push
completes in any order, the root last too, with a walk in between; opening takes one round trip; gone and back; an edit
moves exactly the changed chunks; late announcements never take a replica back; the walk yields exactly the differing
leaves; the largest chunk's element fills the datagram; a root's count allocates nothing until its chunks come; the tree
after any set/splice equals a rebuild; a table over a listing (each sender resending until acknowledged) reads only
snapshots the sender had, and a listing whose push was lost whole comes again by its sender's resend; ids, what values
open and close, rekey, late notifications.

## A part's definitions

A part that syncs its states with this library declares, in its own JSON (`<part>` its name), what its sender and
receiver exchange, each carrying the shared type as is:
- notifications `<part>.root` (`state_root`), `<part>.chunk` (`state_chunk`), `<part>.gone` (`state_gone`),
  `<part>.hashes` (`state_hashes`, the answer to get_hashes); `<part>.progress` (`state_progress`) if it shows one;
- commands, for a receiver that lacks something (a datagram lost, or a cached state it opens from):
  `<part>.have` (`state_have_params`), `<part>.get_hashes` (`state_get_hashes_params`), `<part>.cancel`
  (`state_cancel_params`);
- its open (key and a u32 `object`) and close, as it has now.
Its code maps `Notify` / `Command` to and from those, one arm each.
