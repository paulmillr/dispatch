# dispatch-protocol-files

The files part: files and directory listings as states of the generic state machine (`helper/protocol/state`), and the
receiving side of a tree of them. Pure: no I/O, no timers. Reading the disk, watching it and the cache directory
(`files.read`, `files.release`) belong to the driver. Its wire types are the generated ones (`messages::api`, from
`helper/protocol/messages/api/1.json` entries `files*`).

## Model

- A file is a state over its bytes, as is (a symlink's: its target). The driver uses `state::Disk` to send file
  contents and `Replica<Cached>` to receive into a cache download file; bytes stay on disk, only the tree is held.
  A changed file syncs only its changed chunks.
- A directory listing is a `State` over `encode(&listing)`, a generated `FilesListing`: its `FilesEntry`s (name as
  raw bytes, kind, size, modified in nanoseconds since the Unix epoch), names in bytewise order, each once. Readers
  skip fields a newer writer appends and keep a kind they don't know as its number. `decode` returns None for bytes
  no listing encodes to.
- A listing names its children by path only (`Path`: the names below the host's root; `wire(path)` is the raw path
  the wire carries). Git status is its own state machine, joined by path too.
- Receiver: the connection's `state::Table` with files' keys, `Key` = (path, deep): what files.open names.
  `children(key, state)` is what a deep directory's held listing has open: directories (deep), files and symlinks
  (the table opens them, and closes what a new listing no longer has, with everything under it). `command(change)` is
  the files.open / files.close for a table change. Deep on or off for an open path is the table's `rekey`: same id,
  what the old key opened closes.

## On the wire

- Links that lose nothing (the app's, a parent helper's over ssh) carry whole values: the helper's files part
  (helper/bin `parts/files.rs`) sends a directory's listing whole as `files.listing` each time it differs from
  the last one sent, and a read's cached copy's path, with `files.progress` while it fills.
- Over UDP the helper sends an open object's current listings as `FilesListings` (its open key and listings in
  below-path order), through `State::send` in Ask mode: files.root/chunk, repaired with files.have/get_hashes and
  files.hashes. Each piece fits one datagram. Keeping the deep open's listings together prevents a later update
  from replacing a lost update to a different directory. `carry`/`carried` and `request`/`requested` map the shared
  state types to files' own generated notifications and commands.
- A receiving helper rebuilds the value in `Part::heard`, checks its open key and sends only changed whole
  files.listing values to the app. It replies after arrivals with `Replica::reply`; its complete have-set is the ack.
  Each sender's `Resend` records emitted pieces, answers through `heard` and repeats its root until acknowledged,
  recovering a push lost whole without receiver polling. Unchanged acknowledged values stay quiet. files.cancel
  stops recovery, and files.gone
  retains the version until a newer root or the app's close. Whole App and SSH listings keep their existing form.
- File contents use files' state messages on every helper link, SSH and UDP. A read result between helpers carries
  the source's root, size and exact transfer lease; the opening helper owns that call, rebuilds the file through
  `Part::heard`, and returns a leased path in its own cache to the app. Remote paths never reach the app. Release
  stops that exact source transfer; a late release cannot stop a newer read of the same object.
  A changed source drops its file and tree but repeats its terminal Gone until that exact lease is released.
- `Out::budget(Class::Files)` admits each chunk before `Disk::chunk` reads it. Active transfers take turns in one
  bounded queue. Preparation and cache finalization run on a bounded I/O worker, without retaining complete files.
  Restart hashes the partial download with `Cached::open`; the tree repairs missing or damaged chunks. A held prior
  revision can seed a new download on disk, so the new state only needs its differing chunks.
- The local driver subscribes through engine System before reading each open directory and re-reads only after
  native invalidations (inotify on Linux, kqueue and FSEvents on macOS). Deep opens subscribe each directory below too; listed
  child directories also invalidate their parent entry's metadata in shallow opens. A new child subscription causes
  one validation read to cover changes since the listing that found it. Changes during a pending read coalesce into
  another read. Unchanged values stay quiet. Reopen fences old replies by object generation and subscription token;
  close and disconnect release subscriptions. There is no watcher polling deadline. System captures the native
  watch effects and events; the files part owns every read and notification.
- macOS (`helper/bin/src/watch/fsevents.rs`): kqueue on each watched path (entries added, removed or renamed, a Unix
  socket bound, a watched file written; at once), and FSEvents for what kqueue on a directory never tells, a write to a
  file already in it: directory events, one stream per watched path no other watched path holds, 50 ms of latency
  (the first event at once). FSEvents never reports a socket's creation, so neither alone will do. What FSEvents tells
  waits as a set of keys (at most one per watched path), never a queue of events; its dropped events and a root that
  moved count as a change of every path below. FSEvents is loaded with the first watch; without it the watch goes on
  with kqueue alone (logged once).

## Limits

- Fixed cuts and position-matched candidates (`helper/protocol/state`): an edit that shifts bytes (an insert into a file, an
  entry added to or removed from a listing) resends every chunk after it. Real edits from the fixtures: a small edit
  near the top of a 10 KB file resends all 10 of its chunks. Content-defined cuts and candidates looked up by hash
  in `helper/protocol/state` fix files and listings alike; nothing here changes.
- A path gone on the host is learned from its parent's listing, or from its state's gone.
- At most 2^32 paths open on one connection (object ids are u32): past that a deep open stops with an assert.
- No SIMD of its own: the hashing is `helper/protocol/state`'s and `messages::sha256`'s.
- Wire paths are raw bytes; the driver's existing file engine still requires UTF-8 paths for opens and reads.

## Tests

`cargo test` (about a second): a real tree synced recursively over a link that loses, doubles, reorders and corrupts
while the host moves between commits (a directory added, files removed, re-added and edited): the receiver ends at
the host's exact tree and never holds a state the sender didn't have; over a clean link each path gets exactly its
changed chunks, each once; opens go out with the next free id and the wire's path; a real listing with 12 of 145 entries edited sends exactly the chunks holding those; every
real listing decodes to itself, no shorter prefix decodes, a newer writer's fields are skipped, malformed names are
refused.

The generated UDP envelope contract also drops complete pushes, loses/doubles/reorders/corrupts chunks across real
tree revisions, checks whole reconstructed values and the 1200-byte datagram bound. The helper's live files test
checks deep listings, recovery, duplicate suppression, close and rekey on the registered surface (`--features
capture`); `DISPATCH_TEST_CAPTURE` optionally names its raw link capture output file.

The helper also sends a 3.6 MB real source file over a fake link that drains slowly, checking its 4,800-byte queue
allowance on every send on SSH and UDP. Its disk receiver restarts from the partial file and finishes with exactly
the source's bytes. Source changes produce only that file's gone. Two real helpers check that a routed read returns
only the opening helper's cached path and that release ends its local lease. Receiver contracts cover partial
resume, cancellation, late work after rekey and retired roots after object reuse.

Fixtures (`fixtures/make.py`, from Dispatch's own history; rerun it to regenerate): `tree/` is
`helper/core/src/system/capture` at commits ebe7d2c, 3e05edc and 8d60e34, with each file's bytes in `tree/blobs/`
named by git blob id; `listing/` is `DispatchTests` at 2359c74 and b329cbc (entries only). Sizes are the blobs',
modified times the committer time of the newest commit touching each path.

## File browser commands

`files.summary {path, limit}` returns one recursive `{files, folders, bytes, truncated}` value. It includes hidden names,
counts symlinks as files without following them, and sums only regular-file bytes. Zero uses the filesystem plugin's
ordinary bounded walk. It does not open a subscription.

`files.write {path, bytes, mode?, replace, parent, replaced?}` publishes a whole file atomically and returns its
`files_revision`. Use the directory listing's `identity` for `parent`; for a replacement, use the listed entry's
`identity` as `replaced`. An existing name without replace fails with `exists`; a changed identity fails with `changed`.
The existing plugin preserves replacement modes and checks publication under the directory lock.

`files.pack {transfer, base, paths, limit}` returns `{archive, entries, files, folders, bytes, size, skipped}` for a
selection packed as tar.zst. Pick a transfer name unique on the link. Read the returned archive with `files.read`,
release each cached copy after use, and drop the archive when finished. The transfer belongs to the calling client.

`files.pack.drop {transfer}` removes the outgoing temporary archive; an unknown transfer is already gone. Closing the
client also removes its archives, including a pack that was still running when the client left.

`files.unpack.open {transfer, target, policy, names, parent, replacements}` stages an incoming archive beside the target
and returns `{transfer, staging}`. `names` are the selected top-level names. `parent` is the target listing's identity;
`replacements` are `{name, device, inode}` values observed for names the replace policy may overwrite. Policies are
`replace`, `keep` and `skip`; keep chooses the old helper's numbered names (`a 2.txt`, `archive.tar 2.gz`, `.env 2`,
`notes. 2`, `Photos.app 2` for a folder), advancing past existing numbers. Replace checks identities again when publishing.

`files.unpack.write {transfer, bytes}` appends archive bytes in call order and returns the cumulative staged byte count.
Await each append before sending the next one. This uses the existing filesystem plugin's bounded request size and
transfer gate.

`files.unpack.close {transfer, commit}` returns `{entries, bytes, replaced, kept, skipped}`. Commit extracts and publishes
the staged selection; false discards it and returns zero totals. Closing the client discards an open transfer and stops
its extraction through the same cleanup path; a commit already publishing is allowed to finish its guarded moves.

`files.read {object, path, offset, length?, revision?}` returns a leased cache `path` and the whole source file's
`revision`. Offset defaults to zero; absent length reads to EOF. A window's cache contains only the requested bytes,
truncated at EOF (including an empty window). Pass the first result's revision for subsequent windows to refuse a
changed file. The same check guards every internal read window. Helper links stream windows through the ordinary
file state chunks; the opening helper returns only its own cache path after verification. `files.release` ends that
cache lease. Revision times describe disk metadata, not protocol event clocks. For a window or a supplied revision,
the source must return matching revision metadata; the opening helper rejects an older source that ignores those
fields. When calling an older local helper directly, a nil result revision means the app must reject a window or
guard request.

`files.open` listings include each symlink's optional `target` kind (none for an unresolved target), each entry's observed
`identity`, and the directory's `identity`. The kind of the entry itself remains symlink.

Paths and names are bytes in the generated API, but the filesystem plugin currently requires UTF-8 paths and emits
lossy UTF-8 names for native names that are not UTF-8. The app cannot safely address those entries through this adapter;
it must not treat a lossy name as a distinct native path. This is an existing plugin limit.

The helper's watcher contracts mutate a real tree under shallow and deep opens, compare whole listings after
writes, creates, renames and removals, reopen and close it, and check pending-read invalidations and replacement
subscriptions. The shared engine bridge retains each part's events independently, including with 145 directory
subscriptions. Native path replacement and FSEvents coalescing/root selection have separate deterministic contracts.
