# dispatch-protocol-git

The read-only git part. The app opens a `GitKey` under an object id (`git.open`), and the helper sends its newest
structured `GitState` as `git.state`, only when the value changed. `git.close` ends the read and drops its late
answers. Git arguments, output formats, error classification and parsing stay on the host.

- `GitKey { root, item }` names a repository and what to read.
  - `Repository` finds the enclosing work tree and preserves the opened folder's symlink spelling, including a link
    with a different name, using `GitQueries`' parent lookup.
  - `Status` returns branch, full HEAD, upstream, ahead/behind, ignored paths and staged/unstaged/untracked changes.
    Numstat counts are folded into each listed change; a path changed on both sides appears twice, and binary counts
    are absent. `representable` says whether its names survived the old runner's UTF-8 conversion.
  - `Branches` returns local branches, remotes and tags, with peeled commits, typed display refs and HEAD's commit.
    An unborn HEAD is absent; a remote symbolic HEAD has no display ref.
  - `Count(history)` returns the commit count, and `Page(history, index)` returns 200 commits counted from the oldest
    commit, newest first within each page. The raw log supplies signature kinds without verifying them. A commit on
    top changes only the newest page; a merge can change older pages.
  - `Commit` returns the commit and its files' counts and letters. A merge's letters are against its first parent.
  - `File` and `Change` return a decoded file diff, including binary sizes when available.
  - `Source` returns the new side of the commit's whole-file patch, or the existing reason it cannot be shown.
  - `Signature` returns the host verifier's verdict, trust, signer and key, or why it could not check.
  - `Branch` returns the space header's branch from `.git/HEAD`, including nested directories and worktrees, without
    running git. It delegates to the existing `files.branch` handler inside the helper.
- Values are generated from `messages/api/1.json`.
  - `GitState` is a union of repository, status, branches, count, page, commit, diff, source, signature, branch and
    failure. No raw command result is sent; `GitResult` is an internal Rust input to the readers.
  - Failures retain git's words and distinguish a folder outside a work tree. A stopped or busy run keeps the previous
    value and schedules another read. Every completed read frees its waiting slots, including a failed one.
  - Counts use `u32`. A commit's author date is its Unix date as recorded by git, not a protocol event clock.
  - `GitState::write` writes a value, and `decode` reads its complete bytes in place.
- The crate has no I/O or external dependencies.
  - `runs` gives the old app's allowed arguments, `read` assembles their answers, and `repository` handles its parent
    queries. The helper's part runs them through the existing safe `files.git` handler.
  - Readers in `parse`, `diff` and `signature` port `Dispatch/Files/GitParsers.swift` and `GitQueries.swift` rules:
    incomplete records are discarded, hashes/parents/dates checked, renames paired, C quoting decoded, and signature
    headers distinguished from message text. Count/letter lookups use maps, preserving the original duplicate rules.
  - A key refuses invalid hashes, escaping/absolute paths, NULs, names changed to U+FFFD and unknown items/filters.
    Pathspec magic is passed literally.
- Reads keep the existing state model.
  - Keys that can change are reread every two seconds; only changed values are notified. Closing or reopening an
    object cancels its calls, so an old answer cannot become the new key's value.
  - Hash-keyed commits, files, sources and signature checks are read once. Their decorations are those at that read;
    the independent branches value supplies current refs.
  - Values are whole over pipes and SSH. Over UDP, `State::send(object, bytes, Recovery::Ask)` sends `git.root` and
    changed `git.chunk` pieces. `git.have` / `git.get_hashes` get the newest root/chunks or `git.hashes`; a missing
    object answers `git.gone`. `git.cancel` pauses its transfer until another have/get_hashes; reads still keep the
    newest value. Each piece fits one 1200-byte datagram with its outer header.
  - UDP bytes are a generated `GitValue`: a sized `GitKey` followed by a sized `GitUpdate`. The key prevents a late old
    value being shown after an object was reopened. Transport versions continue beyond old opens without keeping
    closed objects; the app's update versions keep their existing meaning.
  - The receiving part observes remote opens before forwarding them, so it can recover even a first push lost whole.
    `Part::heard` rebuilds complete values by route and object, and passes only the corresponding whole `git.state`
    to the app. Closed objects drop their replicas. Whole SSH notifications pass through without state replies.
  - The receiver sends `Replica::reply(object)` after arrivals: the have-set acknowledges a complete value or asks
    for what is missing; a hash walk sends get_hashes. It has no recovery timer. Each sender keeps `Resend` beside
    its pieces, records every piece sent, and checks each command before answering. Until acknowledged it resends
    only the root on `Resend`'s deadline (the shared default RTO, since the part has no link RTO). The two-second
    cadence is only for rereading git. Command delivery retries replies.
    The shared state library owns chunks, hashes and hash walks; git owns the messages and when to send them.
- Existing boundaries remain.
  - The old git runner accepts UTF-8 paths; the wire's root bytes do not remove that restriction. Names the old runner
    replaced with U+FFFD are marked unrepresentable and refused as diff keys.
  - The old command bounds still apply; status/pages/details/diffs expose truncation. A truncated whole source is
    refused, as before. Untracked content and its line counts remain file reads.

## Tests and fixtures

- `cargo test` checks complete values against the original Swift readers on 50 cases, plus repository spelling,
  quoting, required-run failures, real captured queries, growing histories and chunk delivery under loss/reordering.
- The helper's git tests cover notifications through `parts::all`, changes after edits and commits, fixed commits,
  close/reopen, `.git/HEAD` reads, recovery after a busy run, UDP loss/reordering/reopen/route isolation and transfer cancellation.
- `fixtures/oracle.py CHECKOUT WORK` compiles the original Swift models/readers and test data with the generated
  `Api`, then writes `oracle.cases`. Inspect `--dry-run` first; WORK holds compiler output. `oracle.provenance` records
  relative source paths and their SHA-256 hashes; the generator changes no original Swift file.
- `fixtures/generate.py HELPER REPLAYS` regenerates the three real helper captures; `provenance.tsv` records their
  source and hash. `fixtures/history.py WORK` rebuilds the fixed 205-commit history and its later commit/merge states.
