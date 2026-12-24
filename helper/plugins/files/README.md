# dispatch-protocol-files

The files part: files and directory listings as states of the generic state machine (`helper/protocol/state`), and the
receiving side of a tree of them. Pure: no I/O, no timers. Reading the disk, watching it and the read cache belong to
the driver (`helper/bin` `parts/files.rs`). Its wire types are the generated ones (`messages::api`, the `files*`
entries of `helper/protocol/messages/api/<N>.json`).

## Model

- A file is a state over its bytes (a symlink's: its target). `state::Disk` sends contents and `Replica<Cached>`
  receives them into a download file, so bytes stay on disk and only the tree is held. A changed file syncs only its
  changed chunks.
- A directory listing is a `State` over an encoded `FilesListing`: entries with raw name bytes, in bytewise order,
  each once. Readers skip fields a newer writer appends and keep a kind they don't know as its number.
- A listing names its children by path only. Git status is its own state machine, joined by path.
- The receiver is the connection's `state::Table` with `Key` = (path, deep). `children(key, state)` is what a deep
  directory's listing has open; `command(change)` is the files.open or files.close for a table change. Turning deep on
  or off for an open path is `rekey`: the same id, and what the old key opened closes.

## On the wire

- **Whole values** go to the app and over ssh: a listing as `files.listing` each time it differs from the last one
  sent, and a read's cached path, with `files.progress` while it fills.
- **Over UDP** an open object's current listings go together (`FilesListings`) in pieces, recovered as
  helper/protocol/state's README says (Ask mode). Together, so that a later update cannot replace a lost update of
  another directory. `carry`, `carried`, `request` and `requested` map the shared state types to files' own messages.
- **File contents** use files' state messages between helpers on every link. A read result between helpers carries the
  source's root, size and exact lease; the opening helper rebuilds the file and returns a leased path in its own
  cache. A remote path never reaches the app. Release stops that exact transfer, so a late release cannot stop a newer
  read of the same object.
- `Out::budget(Class::Files)` admits each chunk before the disk is read, and transfers take turns. A restart goes on
  from the partial download, and a held older revision seeds a new one.
- **Watching.** The driver subscribes before it reads a directory and reads again only after a native invalidation,
  never on a timer. Changes during a pending read lead to one more read. A new child subscription causes one read, for
  what changed since the listing that found it. Object generation and subscription token fence late replies.
- **macOS** (`helper/bin/src/watch/fsevents.rs`): kqueue on each watched path tells of entries added, removed or
  renamed, a Unix socket bound and a watched file written, at once. FSEvents tells what kqueue on a directory never
  does, a write to a file already in it, with 50 ms of latency. FSEvents never reports a socket's creation, so neither
  alone will do. What FSEvents tells waits as a set of keys, never a queue; dropped events and a moved root count as a
  change of every path below. Without FSEvents the watch goes on with kqueue alone (logged once).

## Limits

- Cuts are fixed and candidates matched by position: an edit that shifts bytes resends every chunk after it.
- A path gone on the host is learned from its parent's listing, or from its state's gone.
- At most 2^32 paths open on one connection (object ids are u32): past that a deep open stops with an assert.
- Wire paths are raw bytes, but the driver requires UTF-8 paths and lists other names lossily. The app cannot address
  those entries and must not treat a lossy name as a native path.

## Tests

`cargo test` syncs a real tree recursively over a link that loses, doubles, reorders and corrupts while the host moves
between commits: the receiver ends at the host's exact tree and never holds a state the sender did not have. The
driver's tests are in `helper/bin` (`parts/files.test.rs`, `parts/files/*.test.rs`, `watch.test.rs`);
`DISPATCH_TEST_CAPTURE` names a file for the raw link capture of one of them.

Fixtures come from Dispatch's own history (`fixtures/make.py`; rerun it to regenerate): `tree/` is
`helper/core/src/system/capture` at commits ebe7d2c, 3e05edc and 8d60e34, with each file's bytes in `tree/blobs/`
named by git blob id; `listing/` is `DispatchTests` at 2359c74 and b329cbc (entries only). Modified times are the
committer time of the newest commit touching each path.

## File browser commands

- `files.summary {path, limit}`: one recursive `{files, folders, bytes, truncated}`. Hidden names count, symlinks
  count as files and are not followed, and only regular files' bytes are summed. Zero uses the ordinary bounded walk.
- `files.write {path, bytes, mode?, replace, parent, replaced?}`: publishes a whole file atomically and returns its
  `files_revision`. `parent` is the listing's `identity`, `replaced` the listed entry's. An existing name without
  `replace` fails with `exists`, a changed identity with `changed`. A replacement keeps the file's mode.
- `files.pack {transfer, base, paths, limit}`: a selection as tar.zst, returning the archive's path with its counts.
  Pick a transfer name unique on the link, read the archive with `files.read`, and drop it (`files.pack.drop`) when
  finished. Closing the client also removes its archives, a pack still running included.
- `files.unpack.open`: stages an incoming archive beside the target. `names`, `kinds`, `entries` and `bytes` are what
  the packer reported. `parent` is the target listing's identity; `replacements` are the identities seen for the names
  the replace policy may overwrite, checked again when publishing. Policies: `replace`, `skip`, and `keep`, which
  numbers names (`a 2.txt`, `archive.tar 2.gz`, `.env 2`, `Photos.app 2` for a folder).
- `files.unpack.write {transfer, bytes}`: appends in call order. Await each append before sending the next.
- `files.unpack.close {transfer, commit}`: true extracts and publishes; false discards and returns zero totals.
  Closing the client discards an open transfer; a commit already publishing finishes its guarded moves.
- `files.read {object, path, offset, length?, revision?}`: a leased cache path holding only the window asked for, and
  the whole source file's `revision`. Pass the first result's revision for later windows, to refuse a changed file;
  the same check guards every internal read. An older source that ignores these fields is refused by the opening
  helper. When an older local helper returns no revision, the app must refuse a window or guard request.
  `files.release` ends the lease.
- `files.open`: listings include each symlink's optional `target` kind (none when it does not resolve) and the
  `identity` of each entry and of the directory.
