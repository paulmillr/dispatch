# Verifying the protocol crates

How each crate under `protocol/` is checked, with the commands. Paths are relative to the Dispatch tree. Rust tools
build with `cargo --offline`; put build output outside the tree (`CARGO_TARGET_DIR=...`).

## term (`helper/term`)

### Tests

```sh
cd helper/term
cargo +stable test --release --offline
```

- Ghostty's screens for the helper's 57 cases, 28 wide character / grapheme cluster cases and 15 resize cases
  (fixtures made through herdr, `fixtures/cases.py`, `fixtures/ghostty.py`), recorded corpus streams fed whole, cut
  randomly and byte by byte, the replies and input encodings the recordings hold, the answers each viewer gets, the
  replica under loss / reordering / duplication, the renderer's round trips (full target, a lesser one, a stock mosh
  client; a state shown already takes nothing), resizes keeping every line, the scrollback's zstd blocks (any budget
  keeps the newest rows within it, counted compressed; rows read back from any position, across blocks, are the rows
  pushed; a row longer than a block has one of its own), the vector loops against plain ones
  on every input, the mosh profiles (host bytes, program output for a stock mosh viewer), random input.
- Upstream Ghostty's behavior the app's port did not have: 87 cases (`fixtures/parity.py`; semantic prompts, replies,
  colors, protected cells, margins, reverse wrap, DECCOLM, pointer, progress, status records, clipboards, drag and
  drop, input modes) whose transcript equals libghostty-vt's (`fixtures/parity.expected`, written by the comparison
  tool below); every parity case's state drawn by the renderer from a new terminal and from each other; upstream's
  drag and drop test vectors; the status and events as a receiver is told them.
- What programs announce: a `Scanner` with `Term::draw` and `Term::note` against `Term::feed` (the same screen,
  events, blobs and status) over every fixture stream, cut at random; with `CORPUS=<dir>` also every `*.stream` there
  (the replay corpus extracted below: `CORPUS=<streams> cargo +stable test --release --offline scanning`).
- Kitty graphics: upstream Ghostty's placements and replies for 43 cases (`fixtures/kitty.py`, `fixtures/kitty.expected`
  written by the comparison tool below; upstream's refusals of an image for its content read as `OK`, as this crate
  reads nothing of an image but its size), Pi showing images (`fixtures/apps/pi-image.stream`), the bytes kept under
  their SHA-256, a lesser target's labels, commands shuffled, damaged and made up (render and replica reach each
  state), the images switch off and on (as without support, nothing allocated for a payload; then as with support);
  zlib streams against Python's zlib (`fixtures/inflate.py`: the start of what was compressed, as many bytes as asked),
  a PNG's size read from its header whatever else it holds, SHA-256 against FIPS 180-2's vectors and the CPU's SHA
  instructions against plain rounds (the instructions run only where the CPU has them: for SHA-NI on a machine without
  it, run the test binary under `qemu-x86_64 -cpu max`; `qemu-aarch64 -cpu max` has the ARM ones).
- aarch64: `cargo +nightly test --release --offline --target aarch64-unknown-linux-musl --no-run` with
  `CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C linker=rust-lld -C linker-flavor=ld.lld"` and, for
  helper/protocol/zstd's C, `CC="clang --target=aarch64-unknown-linux-musl -U__musl__ -ffreestanding -nostdlibinc -isystem
  <Vendor/Zstd/freestanding>"` (the helper's Linux flags: no aarch64 libc headers are needed; clang 19 here), then run
  the test binary under `qemu-aarch64` with `CARGO_MANIFEST_DIR=helper/term`.

### Against upstream Ghostty (libghostty-vt)

Build libghostty-vt from a Ghostty checkout (compared at commit b58ef1d678be2747c830bc1b1e6c0a086afecf9a; offline once
its zig packages are in the zig cache):

```sh
cd <ghostty checkout>
zig build -Demit-lib-vt -Doptimize=ReleaseFast -j2 --prefix <out> --cache-dir <cache>
```

Then feed the same bytes to both terminals and compare, after every piece, each cell of the shown screen (text, width
or spacer kind, colors, renditions, underline, hyperlink URI), each row's wrap flag, the cursor and its visibility, the
replicated modes, kitty keyboard flags, title, working directory, the scrollback's length and newest rows (neither
side limits its scrollback), kitty graphics placements (where each shows, its cells and source rectangle, z, the
image's pixels: this crate's bytes decoded by the system's libpng 1.6 and zlib, libghostty-vt's PNGs decoded by the
same libpng) and the replies; it ends with a count of pieces per kind of difference (`GHOSTTY_ALL=1` prints both
screens at each stream's first difference):

```sh
cd helper/term
GHOSTTY_VT=<out> cargo +stable build --release --offline --manifest-path ghostty/Cargo.toml
LD_LIBRARY_PATH=<out>/lib <target>/release/dispatch-protocol-term-ghostty fixtures/   # or *.stream files, directories
```

The parity cases' transcript (the tests compare this crate's with it), and key encoding against libghostty-vt's key
encoder (every key, set of modifiers and locks, action, text and mode; prints the events that differ):

```sh
python3 fixtures/parity.py                                  # writes fixtures/parity.stream
LD_LIBRARY_PATH=<out>/lib <target>/release/dispatch-protocol-term-ghostty parity fixtures/parity.stream > fixtures/parity.expected
LD_LIBRARY_PATH=<out>/lib <target>/release/dispatch-protocol-term-ghostty keys
```

Kitty graphics transcripts (replies and placements after each piece that changed them; the tests compare this crate's
with the one kept):

```sh
python3 fixtures/kitty.py <ghostty checkout>   # writes fixtures/kitty.stream
LD_LIBRARY_PATH=<out>/lib <target>/release/dispatch-protocol-term-ghostty kitty fixtures/kitty.stream \
  fixtures/apps/pi-image.stream fixtures/claude.stream > fixtures/kitty.expected
```

Results (commit above):

- Every parity case agrees (264 pieces); key encoding agrees on all 190,848 events but for two platform rules (this
  crate follows Ghostty on macOS; the library here is built for Linux).
- Fixtures and cases agree except one place where the app's port is kept: moving a cursor that waits to wrap past its
  cell when a resize leaves it off the last column (the port and herdr's Ghostty keep the pending wrap; `resize.json`
  holds the case).
- The whole corpus (839 streams, 204,226 pieces, `oracle/sweep.py` below): no piece differs (before this round 11,337
  did: titles of 256 bytes or more and `ED 2` at a shell prompt; then 15,578 once progress, status records and every
  reply were compared too).
- Mode 12 (cursor blinking) is left out of the comparison: libghostty-vt refuses it as a reset default, so after RIS or
  `CSI 0 q` it is off there while the app's default (and this crate's) is on.

Head-to-head speed (the same streams through each, bytes in to state applied, CPU time medians of 9 runs taking turns,
end states checked equal; with a 50 MB scrollback each, then none), with the app's terminal (Vendor/Term) as a third
when `SWIFT_TERM` names it built as a library (Swift 6 on Linux; the whole module with the glue, as the app specializes
its stream handler inside the module; about 4 minutes):

```sh
swiftc -O -wmo -parse-as-library -module-name Term -emit-library -o <dir>/libtermswift.so \
  Vendor/Term/Sources/Term/*.swift helper/term/ghostty/swift/Glue.swift
cd helper/term
GHOSTTY_VT=<out> cargo +stable build --release --offline --manifest-path ghostty/Cargo.toml
LD_LIBRARY_PATH=<out>/lib SWIFT_TERM=<dir>/libtermswift.so taskset -c <cpu>,<its sibling> \
  <target>/release/dispatch-protocol-term-ghostty bench fixtures/{codex,claude,seq,yes,shell,source,json}.stream
```

It also times the scanner alone over each stream (its events checked equal to what the terminal logged) and 500
scanners taking turns, 4 KiB at a time, over all the streams given (`flood`).

Pin to one physical core no other program is busy on, both of its hardware threads (siblings:
`/sys/devices/system/cpu/cpuN/topology/thread_siblings_list`): a busy sibling halves either side's speed. Build with
`CARGO_PROFILE_RELEASE_OPT_LEVEL=s` for Dispatch's opt-level, and add `CARGO_PROFILE_RELEASE_LTO=fat
CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 CARGO_PROFILE_RELEASE_PANIC=abort` for its whole release profile
(helper/Cargo.toml). The README has the numbers.

### Against the helper's capture screen

```sh
cd helper/term
cargo build --release --offline --manifest-path oracle/Cargo.toml   # builds the helper's core (its build needs xcrun)
<target>/release/dispatch-protocol-term-oracle fixtures/
```

Compares the lines both draw (text one byte per cell, the row they start on) after every piece.

### Over the whole replay corpus

Extract every pty stream and herdr `terminal.frame` stream with the capture tool (a helper built with the `capture`
feature, docs/replay.md), then run either comparison on the directory:

```sh
python3 helper/term/oracle/sweep.py <helper> helper/term/fixtures/corpus.py <streams> 1000000 replays/**/*.rpl.zst
```

### Benchmarks

```sh
cd helper/term
taskset -c <cpu>,<its sibling> cargo +stable bench --offline
PROFILE=json SCROLLBACK=0 perf record <bench binary>   # one stream, many times, for a profiler (SCROLLBACK: bytes)
```

## sync (`protocol/sync`)

Dispatch's own protocol (README.md there) and its driver `ours` (`protocol/sync/driver`).

### Tests

```sh
cd protocol/sync
cargo test --release --offline        # SWARM=N seeds per program for the simulator's swarm (default 40)
```

- Primitives: frames (`messages/*.json`, generated by helper/protocol/codegen: the build fails on a violation of the
  append-only rule, codegen's tests feed it broken definitions), ack sets (every density, malformed input), packets
  (buckets, compression, packing), epoch keys, acks and loss detection and probes, streams over a lossy channel, input
  records and pacing.
- The simulator (`src/sim.rs`): host and viewer in one process on a virtual clock, real program output
  (`helper/term/fixtures/*.stream`) with typing and resizes, seeded faults per direction (burst loss, jitter,
  duplication, a bottleneck with a queue, fades, blackouts, address changes, sleep, bit flips, viewer restarts).
  Checked after every step: the viewer shows only states the host had (screens and the mux tree), input reaches the
  program exactly once, in order, one keyboard read per write (across a restart: each incarnation's keys a prefix of
  what was typed into it), scrollback rows and events arrive exactly once and in order, the host's own, except
  announced skips (a gap only over what the store no longer has, a run only over rewrapped rows or before the
  viewer's history), nonces never repeat, records stay bounded; at the end the viewer holds the host's state, its
  logs reached the stores' ends, and the program read everything typed into the last incarnation.
- The relative oracle, the same seeds through ssp's mosh mode on the same simulated network (ignored by default):

```sh
SWARM=20 FIXTURE=shell.stream cargo test --release --offline sim::tests::oracle -- --ignored --nocapture
PROFILES=lossy-wifi,unstable SWARM=5 cargo test --release --offline sim::tests::profiles -- --ignored --nocapture
cargo test --release --offline sim::tests::typing -- --ignored --nocapture   # PAD=0: without size buckets
```

### In the bed

```sh
cd protocol/sync/driver && cargo build --release --offline     # the binary must be named `ours`
python3 helper/bed/bed.py run --out OUT --transport ours --transport ours-ssh ... --ours <target>/release/ours
```

`ours` bootstraps over ssh and speaks UDP; `ours-ssh` speaks the same protocol over the ssh channel (no resends).
A restarted viewer resumes with `ours --resume HOST` (the session file `~/.ours/HOST` the first run wrote; no ssh).
In the pane, `"$OURS" send PATH` has the host send a file to the viewer (`--downloads=DIR` on the viewer, the
directory it started in by default; `NAME.part` while it comes, then `NAME`, never over an existing file).

## zstd (`helper/protocol/zstd`)

Dispatch's vendored zstd, built (build.rs) and called (`Zstd`) for sync's datagram bodies and term's scrollback
blocks. It is checked through them: sync's wire tests (bodies through each codec and back) and term's scrollback tests
(every block compressed and read back). Built for another target, `CC` names a compiler for it (aarch64 musl: term's
section above).

## Messages in Rust and Swift (`helper/protocol/codegen`, `helper/protocol/messages`, `helper/protocol/swift`)

One generator, two outputs: `helper/protocol/codegen` reads and checks the parts' definitions (`helper/protocol/messages/versions/<N>/`,
one file per object) and renders Rust (the `messages` crate's `api`) and Swift (`helper/protocol/messages`' build rewrites the
Swift package's `Sources/DispatchWire/Api.swift` when the definitions change, with a warning: commit it). The old
single-file definitions (`versions/<N>.json`) render Rust only, while Rust code still reads them. Swift 6.0 or later;
the package builds and tests on Linux.

```sh
cd helper/protocol/codegen && cargo test --offline            # each file's rules and the append-only rule, every refusal
cd helper/protocol/messages && cargo test --offline           # wire, ranges, channel context, frames of every class
cd helper/protocol/swift && swift test                        # the Swift side alone: varints, UTF-8, ranges, the example part
swift build -c release --product LinkTestee --scratch-path <build>
cd conformance && cargo run --release --offline -- link <build>/release/LinkTestee <work>
```

- The link test: the Swift app side (DispatchLink) against a Rust host over a pipe, envelopes both ways
  (helper/protocol/swift/conformance/src/link.rs).

## Models (TLA+ and Lean)

Each model lies next to the code it checks and is named after it. TLA+ models are checked with TLC (`tla2tools.jar`,
Java 11 or later), from the model's directory, its state files outside the tree (TLC also unpacks its standard
modules into `java.io.tmpdir`; `-Djava.io.tmpdir=<dir>` moves them):

```sh
java -XX:+UseParallelGC -Xmx2g -cp <tla2tools.jar> tlc2.TLC -workers 2 -metadir <dir outside the tree> \
  -coverage 1 -config <cfg> <model>.tla
```

- A cfg passes with "Model checking completed. No error has been found." `-coverage 1` prints how often each action
  fired (by name, or as `Next (line ...)`, the line of its disjunct in `Next`): every action fires in some cfg (the
  calm-phase actions only in cfgs with `Live = TRUE`).
- A mutant cfg (`<model>.mutants/*.cfg`) breaks one rule; its first line says what TLC must report (a property
  violated, or a deadlock: stuck short of the sender's state with nothing left to send). Run each and compare:

```sh
for m in <model>.mutants/*.cfg; do head -1 "$m"; java ... -config "$m" <model>.tla | grep -E 'violated|Deadlock|No error'; done
```

- No CONSTRAINT or ACTION_CONSTRAINT anywhere; deadlock checking is on. A `Done` step lets a finished run stutter
  (the sender made its calls and the network calmed with the receiver caught up, or a model's network is off); any
  other state without a next step is reported.
- Every model whose receiver shows a state has `ShownInHistory`: what it shows is a state its source had (nothing
  stitched together from different moments), each with a mutant that stitches. The stream, log and input models hand
  on positions instead; theirs is exact delivery (`InOrder`, `ItemExact`, `RecordsWhole`).
- Lean files use core Lean 4 only (checked with 4.35.0), each alone: `lean <file>.lean`. Every theorem's
  `#print axioms` is in the file and lists at most propext, Classical.choice, Quot.sound; nothing in them weakens
  checking (`grep -nE 'sorry|admit|^\s*axiom|native_decide|implemented_by|unsafe|partial|opaque|#exit|set_option'`
  finds nothing).

Each model and proof lists the source files it was checked against with their sha256 (`\* source: <path> sha256
<hex>` lines in its header; Lean: `-- source:`). `python3 helper/models.py` says which are stale (a listed file
changed since; exit status 1 if any). A stale model is not wrong yet: re-read what changed, bring the model to it, run
its cfgs and mutants, then `python3 helper/models.py stamp <model>` records the new hashes.

Times below: 2 workers on one core's two hardware threads.

### term (`helper/term/src/sync.tla`, `sync.lean`)

The terminal's stamping (`next`, `commit`; writes, scrolls and moves with fresh rows, the alternate screen, meta,
logs, resize), `changes(since)`, `Replica` (`apply`, `complete`, `collect`) as written, and a log consumer with a
cursor. Before the network calms any unit the terminal produced may arrive at any time, any number of times; once
calm, the change set from the replica's version arrives in the order sent. Placements are units like rows; image
bytes are not modeled.

| cfg              | covers                                                                    | states    | time   |
| ---------------- | ------------------------------------------------------------------------- | --------- | ------ |
| `sync.cfg`       | safety: 2 + 1 rows, 3 versions, every kind of call, a log keeping 1 entry | 2,310,563 | 21 min |
| `sync.live.cfg`  | as above with 1 + 1 rows, and the network calms (`Converges`)             | 1,309,405 | 12 min |
| `sync.alone.cfg` | the terminal's own rules without a network: 2 + 2 rows, 6 versions        | 402,234   | 6 min  |

Properties: `ShownInHistory` (the replica's whole snapshot is the terminal's at that version), `KeysUnique` (one
key, one content over the history), `CollectSafe` (a unit a later state uses at or below version v is one state v
uses: what lets `collect` drop units), `LogExact`, `LogNoSilentLoss` (each log position delivered once, in order, or
a gap the terminal dropped), `Monotone`, `Converges`.

| mutant (`sync.mutants/`) | rule broken                                                        | TLC reports       |
| ------------------------ | ------------------------------------------------------------------ | ----------------- |
| `newest_wins`            | the newest held unit per id is shown, no exact versions (stitches) | `ShownInHistory`  |
| `collect_used`           | `collect` drops rows the shown frame uses                          | `ShownInHistory`  |
| `unstamped_write`        | a row changes without a new version                                | `KeysUnique`      |
| `spare_identity`         | a row that left comes back with its old id and version             | `CollectSafe`     |
| `spare_identity.live`    | the same, seen from the replica                                    | `Converges`       |
| `older_frames`           | frames older than the shown one are kept                           | `Monotone`        |
| `consume_on_arrival`     | the app takes log units as they arrive, no cursor                  | `LogExact`        |
| `skip_to_end`            | the consumer skips to the log's end, not its floor                 | `LogNoSilentLoss` |
| `assume_delivered`       | the sender diffs from the previous version, never the acknowledged | `Converges`       |

`sync.lean`, for every size and any arrival order: a complete frame shows exactly the terminal's state at its
version (`exactness`, `shows_only_states_the_terminal_had`); the replica's steps keep that (`step_inv`) and never go
back (`step_monotone`); with `CollectSafe`, every unit of `changes(b)` at w arriving (anything else in between), from
a replica showing b or later, makes frame w complete (`run_converges`). Abstracted: keys and contents are opaque, a
frame names layouts and meta, a layout names rows (two levels).

### mux (`helper/multiplexers/src/replica.tla`, `replica.lean`)

The model's edits (create, place, detach, remove, rename, active; `settle` as written), `commit` (a changed body or a
node coming into the tree gets the version, and every container above it), `changes(since)` (parents first), and
`Replica` as written (exact (id, version) lookups, kinds, a version per child, no node twice; keeps only newer
units). Before calm any unit the tree had may arrive at any time; once calm, the change set from the replica's
version arrives in order.

| cfg                | covers                                                                | states  | time  |
| ------------------ | --------------------------------------------------------------------- | ------- | ----- |
| `replica.cfg`      | from the root alone: 3 ids, 6 versions, every edit, the network calms | 306,951 | 2 min |
| `replica.tree.cfg` | from a whole tree (root > session > window > pane): 4 ids, 3 versions | 215,884 | 3 min |
| `replica.live.cfg` | `Converges` as a temporal property: 3 ids, 4 versions                 | 1,229   | 51 s  |

Properties: `ShownInHistory` (the tree shown is the model's tree at some version, unit by unit), `NoTwice`,
`ModelWhole`, `KeysUnique`, `CollectSafe` (a node that left the tree comes back at a new version), `OneResend` (once
calm, one change set from what the replica shows brings it to the model's tree: convergence as a safety property),
`Monotone`, `Converges`.

| mutant (`replica.mutants/`) | rule broken                                                    | TLC reports      |
| --------------------------- | -------------------------------------------------------------- | ---------------- |
| `older_named`               | the replica takes an older unit when the named one is missing  | `ShownInHistory` |
| `repeats`                   | settle keeps a repeated child, the replica does not check      | `NoTwice`        |
| `keep_old_container`        | settle leaves a gained child in its old container              | `ModelWhole`     |
| `body_only`                 | containers above a change are not stamped                      | `KeysUnique`     |
| `body_only.live`            | the same: the replica never sees a newer root                  | `Converges`      |
| `no_reentry`                | a node coming back into the tree keeps its old version         | `CollectSafe`    |
| `no_reentry.resend`         | the same, seen from the replica                                | `OneResend`      |
| `accept_older`              | the replica takes units and roots no newer than the tree shown | `Monotone`       |

`replica.lean`, for every size and depth: a tree the replica's walk returns from any root unit it holds is exactly
the model's tree at some version (`shown_in_history`), given one (id, version) one unit and units only from the
model. Abstracted: a unit is (id, version, children's (id, version)); bodies ride along.

### sync, mosh-style (`protocol/sync/sync.tla`)

Flows of numbered states from a sender to a receiver, messages (base, target, floor = acknowledged, diff) in
fragments (mosh's section 6 without its limits): a state flow (a value; states may be skipped) and a stream (an
append-only list delivered exactly once, in order). Any fragment or acknowledgment may be lost, duplicated,
reordered or delayed until the network calms.

| cfg               | covers                                                                 | states  | time  |
| ----------------- | ---------------------------------------------------------------------- | ------- | ----- |
| `sync.cfg`        | a state flow: 2 keys of 2 values, states 1..3, 2 fragments, 2 partials | 991,394 | 4 min |
| `sync.stream.cfg` | a stream: items 1..3, window 2                                         | 53,152  | 16 s  |
| `sync.flows.cfg`  | both at once, their fragments interleaving: 2 states each              | 691,164 | 4 min |

Properties: `ShownInHistory`, `StateExact` (every state held is the sender's under that number), `StreamExact`,
`BaseHeld` (the receiver holds the state the sender diffs from), `WindowBound`, `Monotone`, `Converges`.

| mutant (`sync.mutants/`) | rule broken                                                      | TLC reports      |
| ------------------------ | ---------------------------------------------------------------- | ---------------- |
| `apply_to_newest.shown`  | a diff goes onto the newest state, not the named base (stitches) | `ShownInHistory` |
| `apply_to_newest`        | the same                                                         | `StateExact`     |
| `apply_to_newest.stream` | the same on a stream                                             | `StreamExact`    |
| `deliver_any`            | a stream delivers every message's items, newest or not           | `StreamExact`    |
| `floor_from_target`      | the receiver drops states below the target, not the floor        | `BaseHeld`       |
| `no_window`              | a stream takes items whatever is unacknowledged                  | `WindowBound`    |
| `show_last`              | the receiver shows every state it stores, also an older one      | `Monotone`       |
| `never_fall_back`        | the sender never diffs from the acknowledged state again         | `Converges`      |
| `one_partial`            | one partial message kept (mosh): two flows' fragments livelock   | `Converges`      |

### Delivery of units (`protocol/sync/src/delivery.tla`)

`Delivery` (delivery.rs): the host sends `changes(shown)` minus units delivered or in flight at that version,
forgets records of keys the change set no longer has; acknowledgments mark units delivered; loss detection (also a
wrong one) makes a unit in flight eligible again. The viewer shows only complete frames, keeps units newer than what
it shows, acknowledges units, reports what it shows. Before calm any unit sent, acknowledgment or report may arrive
at any time; once calm they all arrive and a probe finds units lost before.

| cfg                  | covers                           | states  | time  |
| -------------------- | -------------------------------- | ------- | ----- |
| `delivery.cfg`       | safety: 2 units, 3 versions      | 813,924 | 2 min |
| `delivery.live.cfg`  | convergence: 1 unit, 3 versions  | 203,399 | 49 s  |
| `delivery.live2.cfg` | convergence: 2 units, 2 versions | 77,630  | 28 s  |

Properties: `ShownInHistory`, `CollectSafe` and `KeepsNewer` (the two contracts the delivery rests on), `Monotone`,
`Converges`.

| mutant (`delivery.mutants/`) | rule broken                                              | TLC reports      |
| ---------------------------- | -------------------------------------------------------- | ---------------- |
| `stitch`                     | a frame counts as complete with any version of each unit | `ShownInHistory` |
| `no_check`                   | the newest frame is shown without the completeness check | `ShownInHistory` |
| `reenter`                    | a unit that left comes back with its old id and version  | `CollectSafe`    |
| `drop_newer`                 | the viewer drops units newer than what it shows          | `KeepsNewer`     |
| `older_frames`               | frames older than the shown one are kept                 | `Monotone`       |
| `reenter.live`               | the unit that came back is never sent again              | deadlock         |
| `drop_newer.live`            | a delivered unit is never sent again                     | deadlock         |
| `ack_on_send`                | a unit counts as delivered once sent                     | deadlock         |
| `no_loss`                    | a unit in flight is never declared lost                  | deadlock         |
| `key_only`                   | a key delivered at any version counts as delivered       | deadlock         |

### Streams (`protocol/sync/src/stream.tla`)

`Ledger`, `Outgoing` and `Incoming` (stream.rs) per position, for typed input (viewer.rs, host.rs) and transfers
(transfer.rs): the producer never waits; the sender sends what is not acknowledged below floor + window, and typed
input over datagrams also resends everything not acknowledged while at most `Cumulative` positions are
(`unacked(CUMULATIVE)`); the receiver holds within its window and hands on in order. Acknowledgments are the link's,
per datagram.

| cfg          | covers                                                               | states | time |
| ------------ | -------------------------------------------------------------------- | ------ | ---- |
| `stream.cfg` | 6 positions, a window of 3, a cumulative resend of up to 3, liveness | 7,037  | 3 s  |

Properties: `InOrder` (each position once, in order, nothing skipped), `NoSilentLoss` (what the sender counts as
acknowledged the receiver handed on or holds), `WithinWindow` (everything sent lands inside the receiver's window:
its drop past the window never fires, and it holds only within it), `Converges`.

| mutant (`stream.mutants/`) | rule broken                                                                | TLC reports    |
| -------------------------- | -------------------------------------------------------------------------- | -------------- |
| `unlimited`                | the sender ignores the send limit                                          | `WithinWindow` |
| `small_window`             | none: the code with a window below CUMULATIVE (sim.test.rs `skips` has 16) | `NoSilentLoss` |
| `ack_on_send`              | a position counts as acknowledged once sent                                | `NoSilentLoss` |
| `deliver_any`              | positions are handed on as they arrive                                     | `InOrder`      |
| `no_lost`                  | a loss never puts the position back                                        | `Converges`    |

The receiver's drop past its window has no mutant: while the sender keeps to the limit it never fires
(`WithinWindow`), so taking it out changes nothing TLC can see.

### Logs (`protocol/sync/src/logs.tla`)

A pane's scrollback rows or events as one viewer receives them (logs.rs `Log`, `Incoming`; host.rs), across viewer
restarts. The store keeps `Cap` positions and drops the oldest; a resize re-pushes the rows it holds as a new run, a
clear is a run carrying nothing. Before every send `sync` turns each owed position that is gone into a skip: RUN (not
owed) for a run's rows when the viewer holds history and for what the store dropped before it holds any, GAP (shown)
for what the store dropped once it holds some. A restart starts a new incarnation: rows from the store's start
(`Log::default()`), events from what the last one acknowledged (`Log::new(start)`, owed from there on).

| cfg               | covers                                                                   | states  | time  |
| ----------------- | ------------------------------------------------------------------------ | ------- | ----- |
| `logs.cfg`        | rows: 3 written, 2 kept, 2 resizes or clears, a window of 2, one restart | 366,120 | 3 min |
| `logs.events.cfg` | events: 4 written, 2 kept, a window of 3, one restart                    | 285,533 | 4 min |

Properties: `InOrder` (an incarnation hands on [0, next) in order, each position once, as an item or a skip),
`ItemExact`, `GapIsDrop` (a gap is only what the store dropped), `RowsOwed` (a RUN only before the viewer's history or
over rows rewrapped from rows it holds), `NoDouble` (never a row and the run rewrapping it in one incarnation),
`GapAfterSent`, `HistoryKept` (caught up and calm, the viewer knows of every row the store holds), `NoReplay` (events:
never again what an earlier incarnation acknowledged), `AtLeastOnce` (events: every position handed on by some
incarnation, acknowledged by an earlier one, or inside a gap), `AckedHeld` (what the host counts as acknowledged the
viewer has), `Bounded`, `Converges`.

| mutant (`logs.mutants/`) | rule broken                                                                          | TLC reports    |
| ------------------------ | ------------------------------------------------------------------------------------ | -------------- |
| `events_from_zero`       | after a restart events start from 0: a replay (fixed at sim seed 17)                 | `NoReplay`     |
| `events_from_end`        | after a restart events start from the store's end: what was not acknowledged is lost | `AtLeastOnce`  |
| `events_not_owed`        | an events log calls drops "not owed" until it sent an event (fixed after TLC)        | `AtLeastOnce`  |
| `runs_for_all`           | runs skipped for a viewer holding no history too (fixed at sim seed 17)              | `HistoryKept`  |
| `hide_leading_gap`       | the viewer shows a gap before its first row as not owed                              | `HistoryKept`  |
| `gap_before_history`     | a viewer holding no history is told of a gap (fixed at sim seed 17)                  | `GapAfterSent` |
| `holds_on_ack`           | history counts from rows acknowledged, not sent: rows twice                          | `NoDouble`     |
| `replace_item`           | a late item replaces a held skip the host counts as acknowledged (fixed after TLC)   | `AckedHeld`    |
| `run_any`                | drops are "not owed" also while the viewer holds history                             | `RowsOwed`     |
| `gap_any`                | positions the store still holds are skipped as gaps                                  | `GapIsDrop`    |
| `stale_sync`             | the store moves between `sync` and the send                                          | `ItemExact`    |
| `take_any`               | the viewer hands on any held entry                                                   | `InOrder`      |
| `no_limit`               | the viewer holds any number of entries, the host sends past its limit                | `Bounded`      |
| `no_lost`                | a loss never puts the range back                                                     | `Converges`    |

`Incoming::skip` never replacing a held skip that reaches further has no mutant: the host's skips never overlap, so
the case does not come up.

### Typed input across restarts (`protocol/sync/src/input.tla`)

The host's `Pacer` (input.rs, record.rs; host.rs): records parsed from an incarnation's input stream (in order,
exactly once: stream.tla), cut anywhere; whole records queued and written one at a time; the offset written counted
per stream. A restart drops the partial record, keeps writing what is queued without counting it, and counts the new
stream from 0.

| cfg         | covers                                                    | states | time |
| ----------- | --------------------------------------------------------- | ------ | ---- |
| `input.cfg` | 3 records of 2 bytes per incarnation, 2 restarts, any cut | 6,690  | 2 s  |

Properties: `RecordsWhole` (every record written is one typed record, whole), `InOrder`, `WrittenOffset` (the offset
counts the current stream's records written, nothing else), `LastWhole`, `Converges`.

| mutant (`input.mutants/`) | rule broken                                                     | TLC reports     |
| ------------------------- | --------------------------------------------------------------- | --------------- |
| `glue`                    | the partial record survives a restart (fixed: `Pacer::restart`) | `RecordsWhole`  |
| `glue.last`               | the same, seen from the last incarnation                        | `LastWhole`     |
| `count_old`               | records an earlier stream queued are counted                    | `WrittenOffset` |
| `write_any`               | any queued record is written, not the first                     | `InOrder`       |
| `stall_old`               | records an earlier stream queued are never written              | deadlock        |
