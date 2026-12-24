# dispatch-protocol-git

The read-only git part. The app opens a `GitKey` under an object id (`git.open`), and the helper sends its newest
structured `GitState` as `git.state`, only when the value changed. `git.close` ends the read and drops its late
answers. Git arguments, output formats, error classification and parsing stay on the host. This crate has no I/O: the
driver is `helper/bin` `parts/git.rs`.

`GitKey { root, item }` names a repository and what to read:

- `Repository`: the enclosing work tree, keeping the opened folder's symlink spelling.
- `Status`: branch, full HEAD, upstream, ahead/behind, ignored paths and staged, unstaged and untracked changes. A
  path changed on both sides appears twice, and binary counts are absent.
- `Branches`: local branches, remotes and tags, with peeled commits and HEAD's commit. An unborn HEAD is absent; a
  remote symbolic HEAD has no display ref.
- `Count(history)`, `Page(history, index)`: the commit count, and 200 commits a page counted from the oldest. A commit
  on top therefore changes only the newest page; a merge can change older ones. Signature kinds are listed without
  being verified.
- `Commit`: the commit with its files' counts and letters (a merge's against its first parent).
- `File`, `Change`: a decoded file diff. `Source`: the new side of the whole file, or why it cannot be shown.
- `Signature`: the host verifier's verdict, trust, signer and key, or why it could not check.
- `Branch`: the space header's branch, read from `.git/HEAD` without running git.

## Rules

- No raw command output is sent. Failures keep git's words and tell a folder outside a work tree apart. A stopped or
  busy run keeps the previous value and is read again.
- The runner accepts only UTF-8 paths. A name it changed to U+FFFD is marked not `representable` and refused as a diff
  key. A key also refuses invalid hashes, escaping or absolute paths, NULs and unknown items; pathspec magic is passed
  literally.
- Output is bounded; status, pages, details and diffs say when they were truncated, and a truncated whole source is
  refused.
- Keys that can change are read again every two seconds. A commit, its files, source and signature are fixed by its
  hash and read once; the refs shown with them are those of that moment, and `Branches` has the current ones.
- Values go whole to the app and over ssh. Over UDP they go in pieces, recovered as helper/protocol/state's README
  says (Ask mode). There the bytes are a `GitValue`, the key before the update: a late old value cannot be shown after
  an object was reopened. `git.cancel` pauses a transfer, not the reads.

## Tests and fixtures

- `cargo test` compares with 50 cases written by the app's original Swift parsers, and checks recorded queries,
  growing histories and delivery under loss. The driver's tests are in `helper/bin` `parts/git.test.rs`.
- `fixtures/oracle.py CHECKOUT WORK` (inspect `--dry-run` first) compiles those parsers from a checkout that still has
  `Dispatch/Files/GitParsers.swift` and writes `oracle.cases`. `oracle.provenance` records the sources' paths and
  SHA-256.
- `fixtures/generate.py HELPER REPLAYS` writes the three helper captures' runs; `provenance.tsv` records their source
  and hash. These recordings are no longer in the corpus. In them the status run's argument `--ignored` was renamed to
  `--ignored=matching`: git prints the same bytes for these repositories either way.
- `fixtures/history.py WORK` rebuilds the fixed 205-commit history and its later commit and merge states.
